//! Capability-aware database adapters.
//!
//! Each engine gets its own module with its own SQL; nothing here rewrites one dialect
//! into another. `Session` is a plain enum so adding an engine is a compile-time checklist.

pub mod compare;
pub mod compare_script;
pub mod console;
pub mod copy;
pub mod data_compare;
pub mod ddl;
pub mod dump;
pub mod explain;
pub mod export;
pub mod filter;
pub mod find;
pub mod ident;
pub mod info;
pub mod monitor;
mod mysql;
mod postgres;
pub mod routines;
pub mod script;
pub mod smart;
mod sqlite;
mod sqlserver;
pub mod table_copy;
pub mod table_design;
pub mod users;
pub mod write;

use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::model::{ConnectionProfile, Engine};
use crate::{Error, Result};

/// Longest text prefix sent to the grid for one cell.
pub const MAX_CELL_CHARS: usize = 1000;
/// Longest binary prefix (bytes) sent to the grid for one cell, shown as hex.
pub const MAX_BINARY_BYTES: usize = 24;
pub const MAX_PAGE_SIZE: u32 = 1000;
/// How long the query of a view may run when the view form tries it.
pub const PREVIEW_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// Longest text sent for one cell when its whole value is asked for.
pub const MAX_FULL_CHARS: usize = 1_000_000;
/// Longest binary prefix (bytes) sent for one cell when its whole value is asked for.
pub const MAX_FULL_BYTES: usize = 65_536;

/// What an engine can do. The UI asks instead of guessing from the engine name.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Objects live in schemas inside a database (PostgreSQL) rather than directly in it.
    pub schemas: bool,
    /// DDL participates in transactions and can be rolled back.
    pub transactional_ddl: bool,
    /// `INSERT/UPDATE/DELETE ... RETURNING` is available.
    pub returning: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub engine: Engine,
    pub version: String,
    pub capabilities: Capabilities,
    /// Whether this session is encrypted, when the engine can report it.
    pub tls: Option<bool>,
    /// The server's own answer to "does this session reject writes?".
    pub read_only: bool,
    pub connect_ms: u64,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Namespace {
    pub name: String,
    /// Engine-owned catalogue (information_schema, pg_catalog, ...).
    pub system: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ObjectKind {
    Table,
    View,
    Matview,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DbObject {
    pub name: String,
    pub kind: ObjectKind,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableRef {
    pub database: String,
    /// Required for engines with `capabilities.schemas`.
    #[serde(default)]
    pub schema: Option<String>,
    pub name: String,
}

/// Coarse value family, used for alignment and (later) editors.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ValueKind {
    Number,
    Text,
    Bool,
    Temporal,
    Binary,
    Json,
    Other,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ColumnMeta {
    pub name: String,
    /// Type as the server spells it, e.g. `varchar(255)` or `numeric(12,2)`.
    pub data_type: String,
    pub kind: ValueKind,
    pub nullable: bool,
    pub default: Option<String>,
    pub primary_key: bool,
    /// Value is produced by the server (identity, auto-increment, generated column).
    pub generated: bool,
    /// The grid may write this column (not generated, binary or spatial).
    pub editable: bool,
    /// Type name without length/precision (`character varying`, `numeric`, `bigint`).
    /// Used for casts: casting to `varchar(5)` would silently truncate, whereas casting to
    /// the bare type lets the column assignment enforce its own limits.
    #[serde(skip_serializing)]
    pub base_type: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TableMeta {
    pub columns: Vec<ColumnMeta>,
    /// Primary key columns in key order. Empty when the table has none.
    pub primary_key: Vec<String>,
    /// Planner statistics, not an exact count.
    pub estimated_rows: Option<i64>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SortSpec {
    pub column: String,
    #[serde(default)]
    pub descending: bool,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PageRequest {
    pub offset: u64,
    pub limit: u32,
    #[serde(default)]
    pub sort: Option<SortSpec>,
    /// Conditions a row must meet, all of them. Empty shows every row.
    #[serde(default)]
    pub filters: Vec<filter::Filter>,
    /// A row passes when any one condition holds, instead of all of them.
    #[serde(default)]
    pub match_any: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RowPage {
    pub columns: Vec<ColumnMeta>,
    /// Row-major cells as text exactly as the server renders them; `null` is SQL NULL.
    pub rows: Vec<Vec<Option<String>>>,
    /// `[row, column]` of cells whose value was cut to the preview length.
    pub truncated: Vec<[u32; 2]>,
    pub offset: u64,
    pub has_more: bool,
    /// Primary key columns in key order. Empty when the table has none.
    pub primary_key: Vec<String>,
    /// Planner statistics, not an exact count.
    pub estimated_rows: Option<i64>,
    /// Columns the page is ordered by. Empty means the server's arbitrary order.
    pub ordered_by: Vec<String>,
    pub elapsed_ms: u64,
}

/// How many rows a table has, or how many of them pass a filter: counted, not estimated.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RowCount {
    pub count: u64,
    pub elapsed_ms: u64,
}

/// `SELECT COUNT(*)` with the number rendered to text by the server, like every other value.
fn count_sql(engine: Engine, table: &TableRef, filter: &filter::Where) -> Result<String> {
    let counted = match engine {
        Engine::Postgres => "COUNT(*)::text",
        Engine::Sqlite => "CAST(COUNT(*) AS TEXT)",
        _ => "CAST(COUNT(*) AS CHAR)",
    };
    Ok(format!(
        "SELECT {counted} FROM {}{}",
        write::table_name(engine, table)?,
        filter.sql
    ))
}

/// The whole value of one cell, for the cells a page shows shortened.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CellContent {
    /// As the server renders it; binary as `0x` and hex. `null` is SQL NULL.
    pub value: Option<String>,
    /// Even this was cut: the value is longer than `MAX_FULL_CHARS` / `MAX_FULL_BYTES`.
    pub cut: bool,
}

/// An open, pooled connection to one server, or to one SQLite file.
pub enum Session {
    MySql(mysql::MySqlSession),
    Postgres(Box<postgres::PgSession>),
    Sqlite(Box<sqlite::SqliteSession>),
    SqlServer(Box<sqlserver::SqlServerSession>),
}

/// What SQL Server cannot do yet in this version.
fn not_for_sqlserver() -> Error {
    Error::Unsupported(
        "Not available for SQL Server yet: this version connects, browses, reads rows and runs \
         queries in a query tab"
            .into(),
    )
}

/// The first rows of a query that was only tried, with how long that took.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct QueryPreview {
    #[serde(flatten)]
    pub result: console::ResultPreview,
    pub elapsed_ms: u64,
}

impl Session {
    /// Connect and verify the credentials by asking the server for its version.
    pub async fn connect(profile: &ConnectionProfile, password: Option<&str>) -> Result<Session> {
        // Through an SSH tunnel, the session dials the tunnel's local end and keeps it open.
        let named_host = profile.host.clone();
        let (reached, tunnel) = crate::ssh::reach(profile).await?;
        let profile = &reached;
        match profile.engine {
            Engine::Mysql => Ok(Session::MySql(
                mysql::MySqlSession::connect(profile, password, tunnel).await?,
            )),
            Engine::Postgres => Ok(Session::Postgres(Box::new(
                postgres::PgSession::connect(profile, password, tunnel).await?,
            ))),
            // A file has no password: nothing is read from the keychain for it.
            Engine::Sqlite => Ok(Session::Sqlite(Box::new(
                sqlite::SqliteSession::connect(profile).await?,
            ))),
            Engine::Sqlserver => Ok(Session::SqlServer(Box::new(
                sqlserver::SqlServerSession::connect(profile, password, tunnel, &named_host)
                    .await?,
            ))),
        }
    }

    /// For what SQL Server cannot do yet, where nothing else would refuse it first.
    fn refuse_sqlserver(&self) -> Result<()> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            _ => Ok(()),
        }
    }

    /// Start the session's SSH tunnel again when its `ssh` has ended ([`crate::ssh::Tunnel::heal`]),
    /// before the session is used; returns whether it was started again. On SQL Server, whose
    /// idle connections are used without being tried, those are let go too: they went through
    /// the `ssh` that ended. (sqlx's pools try an idle connection before handing it out.)
    pub async fn heal_tunnel(&self) -> Result<bool> {
        let tunnel = match self {
            Session::MySql(s) => s.tunnel(),
            Session::Postgres(s) => s.tunnel(),
            Session::SqlServer(s) => s.tunnel(),
            Session::Sqlite(_) => None,
        };
        let Some(tunnel) = tunnel else {
            return Ok(false);
        };
        let started = tunnel.heal().await?;
        if started {
            if let Session::SqlServer(s) = self {
                s.forget_idle();
            }
        }
        Ok(started)
    }

    pub fn capabilities(&self) -> Capabilities {
        match self {
            Session::MySql(_) => mysql::CAPABILITIES,
            Session::Postgres(_) => postgres::CAPABILITIES,
            Session::Sqlite(_) => sqlite::CAPABILITIES,
            Session::SqlServer(_) => sqlserver::CAPABILITIES,
        }
    }

    pub async fn server_info(&self) -> Result<ServerInfo> {
        let started = Instant::now();
        let (engine, version, tls, read_only) = match self {
            Session::MySql(s) => (
                Engine::Mysql,
                s.version().await?,
                s.tls().await?,
                s.read_only().await?,
            ),
            Session::Postgres(s) => (
                Engine::Postgres,
                s.version().await?,
                s.tls().await?,
                s.read_only().await?,
            ),
            Session::Sqlite(s) => (Engine::Sqlite, s.version().await?, None, s.read_only()),
            // SQL Server has no session that rejects writes (ADR 0032).
            Session::SqlServer(s) => (Engine::Sqlserver, s.version().await?, s.tls().await?, false),
        };
        Ok(ServerInfo {
            engine,
            version,
            capabilities: self.capabilities(),
            tls,
            read_only,
            connect_ms: started.elapsed().as_millis() as u64,
        })
    }

    pub async fn list_databases(&self) -> Result<Vec<Namespace>> {
        match self {
            Session::MySql(s) => s.list_databases().await,
            Session::Postgres(s) => s.list_databases().await,
            Session::Sqlite(s) => Ok(s.list_databases()),
            Session::SqlServer(s) => s.list_databases().await,
        }
    }

    /// What the server offers for a new database, to fill the form's lists.
    pub async fn database_options(&self) -> Result<ddl::DatabaseOptions> {
        let text =
            |row: &[Option<String>], i: usize| row.get(i).cloned().flatten().unwrap_or_default();
        let mut options = ddl::DatabaseOptions::default();
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                let rows = s
                    .query_text(
                        "SELECT CHARACTER_SET_NAME, DEFAULT_COLLATE_NAME, DESCRIPTION
                         FROM information_schema.CHARACTER_SETS ORDER BY CHARACTER_SET_NAME",
                        &[],
                    )
                    .await?;
                options.charsets = rows
                    .iter()
                    .map(|r| ddl::Charset {
                        name: text(r, 0),
                        default_collation: text(r, 1),
                        description: text(r, 2),
                    })
                    .collect();
                let rows = s
                    .query_text(
                        "SELECT COLLATION_NAME, CHARACTER_SET_NAME FROM information_schema.COLLATIONS
                         WHERE CHARACTER_SET_NAME IS NOT NULL ORDER BY COLLATION_NAME",
                        &[],
                    )
                    .await?;
                options.collations = rows
                    .iter()
                    .map(|r| ddl::Collation {
                        name: text(r, 0),
                        charset: text(r, 1),
                    })
                    .collect();
                let rows = s
                    .query_text("SELECT @@character_set_server, @@collation_server", &[])
                    .await?;
                if let Some(r) = rows.first() {
                    options.default_charset = r.first().cloned().flatten();
                    options.default_collation = r.get(1).cloned().flatten();
                }
            }
            Session::Postgres(s) => {
                let home = s.home().to_string();
                let column = |rows: Vec<Vec<Option<String>>>| -> Vec<String> {
                    rows.iter().map(|r| text(r, 0)).collect()
                };
                options.owners = column(
                    s.query_text(
                        &home,
                        "SELECT rolname::text FROM pg_roles WHERE rolname !~ '^pg_' ORDER BY rolname",
                        &[],
                    )
                    .await?,
                );
                options.current_user = column(
                    s.query_text(&home, "SELECT current_user::text", &[])
                        .await?,
                )
                .into_iter()
                .next();
                options.templates = column(
                    s.query_text(
                        &home,
                        "SELECT datname::text FROM pg_database WHERE datistemplate ORDER BY datname",
                        &[],
                    )
                    .await?,
                );
                // Encoding ids 0..=34 are the ones a database can be stored in; the ids above
                // (SJIS, BIG5, ...) exist for clients only. The server refuses any other.
                options.encodings = column(
                    s.query_text(
                        &home,
                        "SELECT pg_encoding_to_char(e)::text FROM generate_series(0, 34) AS e
                         WHERE pg_encoding_to_char(e) <> '' ORDER BY 1",
                        &[],
                    )
                    .await?,
                );
                options.default_encoding = column(
                    s.query_text(
                        &home,
                        "SELECT pg_encoding_to_char(encoding)::text FROM pg_database WHERE datname = 'template1'",
                        &[],
                    )
                    .await?,
                )
                .into_iter()
                .next();
            }
            Session::Sqlite(_) => {
                // Refuse with the same explanation the statement builder gives.
                ddl::supported(Engine::Sqlite)?;
            }
        }
        Ok(options)
    }

    /// The exact statement `create_database` would run, for the form's preview.
    pub fn create_database_sql(&self, spec: &ddl::NewDatabase) -> Result<String> {
        self.refuse_sqlserver()?;
        ddl::create_database(self.engine(), spec)
    }

    /// Create a database. Returns the statement that ran.
    pub async fn create_database(&self, spec: &ddl::NewDatabase) -> Result<String> {
        let sql = self.create_database_sql(spec)?;
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => s.execute_statement(&sql).await?,
            Session::Postgres(s) => s.execute_statement(&sql).await?,
            Session::Sqlite(_) => unreachable!("refused by create_database_sql"),
        }
        Ok(sql)
    }

    /// What a database is set to now, to fill the edit form.
    pub async fn database_details(&self, name: &str) -> Result<ddl::DatabaseDetails> {
        let mut details = ddl::DatabaseDetails {
            name: name.to_string(),
            protected: ddl::is_protected(self.engine(), name),
            ..Default::default()
        };
        let wanted = [Some(name.to_string())];
        let rows = match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                s.query_text(
                    "SELECT DEFAULT_CHARACTER_SET_NAME, DEFAULT_COLLATION_NAME
                     FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?",
                    &wanted,
                )
                .await?
            }
            Session::Postgres(s) => {
                s.query_text(
                    s.home(),
                    "SELECT pg_get_userbyid(datdba)::text, pg_encoding_to_char(encoding)::text
                     FROM pg_database WHERE datname = $1",
                    &wanted,
                )
                .await?
            }
            Session::Sqlite(_) => {
                ddl::supported(Engine::Sqlite)?;
                Vec::new()
            }
        };
        let row = rows
            .first()
            .ok_or_else(|| Error::NotFound(format!("Database {name}")))?;
        let cell = |i: usize| row.get(i).cloned().flatten();
        match self {
            Session::MySql(_) => (details.charset, details.collation) = (cell(0), cell(1)),
            _ => (details.owner, details.encoding) = (cell(0), cell(1)),
        }
        // What a drop would take with it. Best effort: a database that cannot be looked
        // into (PostgreSQL's `template0`, no privilege) is still shown, without the number.
        let counted = match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                s.query_text(
                    "SELECT CAST(COUNT(*) AS CHAR) FROM information_schema.TABLES
                     WHERE TABLE_SCHEMA = ?",
                    &wanted,
                )
                .await
            }
            Session::Postgres(s) => {
                s.query_text(
                    name,
                    "SELECT count(*)::text FROM pg_class c
                     JOIN pg_namespace n ON n.oid = c.relnamespace
                     WHERE c.relkind IN ('r', 'p', 'v', 'm')
                       AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'",
                    &[],
                )
                .await
            }
            Session::Sqlite(_) => return Ok(details),
        };
        details.tables = counted
            .ok()
            .and_then(|rows| rows.first()?.first()?.as_deref()?.parse().ok());
        Ok(details)
    }

    /// The database this session itself is connected through, which the server will not
    /// drop or rename from here.
    fn refuse_own_database(&self, name: &str, action: &str) -> Result<()> {
        match self {
            Session::Postgres(s) if s.home() == name => Err(Error::Invalid(format!(
                "This connection is opened on “{name}”, so it cannot {action} it. Use a connection whose default database is another one."
            ))),
            _ => Ok(()),
        }
    }

    /// The exact statement `drop_database` would run.
    pub fn drop_database_sql(&self, name: &str) -> Result<String> {
        self.refuse_sqlserver()?;
        self.refuse_own_database(name, "drop")?;
        ddl::drop_database(self.engine(), name)
    }

    /// Drop a database and everything in it. Returns the statement that ran.
    pub async fn drop_database(&self, name: &str) -> Result<String> {
        let sql = self.drop_database_sql(name)?;
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => s.execute_statement(&sql).await?,
            Session::Postgres(s) => {
                s.release(name).await;
                s.execute_statement(&sql).await?
            }
            Session::Sqlite(_) => unreachable!("refused by drop_database_sql"),
        }
        Ok(sql)
    }

    /// Close this session's own idle connections to `database` (PostgreSQL keeps a pool per
    /// database), so that the next use opens new ones: after a restore over it, nothing of
    /// what a connection kept about the old tables is used again. Nothing on other engines.
    pub async fn release_database(&self, name: &str) {
        if let Session::Postgres(s) = self {
            s.release(name).await;
        }
    }

    /// The exact statements `alter_database` would run, in order.
    pub fn alter_database_sql(&self, spec: &ddl::AlterDatabase) -> Result<Vec<String>> {
        self.refuse_sqlserver()?;
        let statements = ddl::alter_database(self.engine(), spec)?;
        if statements.iter().any(|s| s.contains(" RENAME TO ")) {
            self.refuse_own_database(&spec.name, "rename")?;
        }
        Ok(statements)
    }

    /// Change a database. On PostgreSQL the statements run as one unit: all or none.
    pub async fn alter_database(&self, spec: &ddl::AlterDatabase) -> Result<Vec<String>> {
        let statements = self.alter_database_sql(spec)?;
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                for sql in &statements {
                    s.execute_statement(sql).await?;
                }
            }
            Session::Postgres(s) => {
                s.release(&spec.name).await;
                // Several statements sent as one simple query are one implicit transaction.
                s.execute_statement(&statements.join("; ")).await?
            }
            Session::Sqlite(_) => unreachable!("refused by alter_database_sql"),
        }
        Ok(statements)
    }

    /// MySQL server maintenance from the connection's menu. Returns the statement that ran.
    /// Create a table from the table form. Returns the statements that ran: on MySQL one; on
    /// PostgreSQL the `CREATE TABLE` and its comments, sent as one simple query, which the
    /// server runs as one transaction.
    pub async fn create_table(&self, spec: &table_design::NewTable) -> Result<Vec<String>> {
        let statements = table_design::create_table(self.engine(), spec)?;
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => s.execute_statement(&statements[0]).await?,
            Session::Postgres(s) => {
                s.execute_on(&spec.table.database, &statements.join(";\n"))
                    .await?
            }
            Session::Sqlite(_) => unreachable!("refused by table_design::create_table"),
        }
        Ok(statements)
    }

    /// The indexes of a table, the primary key first.
    pub async fn indexes(&self, table: &TableRef) -> Result<Vec<table_design::IndexInfo>> {
        let rows = match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                s.query_text(
                    "SELECT INDEX_NAME, CAST(MIN(NON_UNIQUE) AS CHAR), \
                       GROUP_CONCAT(COALESCE(COLUMN_NAME, '(expression)') ORDER BY SEQ_IN_INDEX SEPARATOR '\n') \
                     FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? \
                     GROUP BY INDEX_NAME ORDER BY INDEX_NAME = 'PRIMARY' DESC, INDEX_NAME",
                    &[Some(table.database.clone()), Some(table.name.clone())],
                )
                .await?
            }
            Session::Postgres(s) => {
                s.query_text(
                    &table.database,
                    "SELECT i.relname::text, CASE WHEN ix.indisunique THEN '0' ELSE '1' END, \
                       array_to_string(ARRAY(SELECT pg_get_indexdef(ix.indexrelid, k + 1, true) \
                         FROM generate_subscripts(ix.indkey, 1) k WHERE k < ix.indnkeyatts ORDER BY k), E'\n'), \
                       CASE WHEN ix.indisprimary THEN '1' ELSE '0' END \
                     FROM pg_index ix JOIN pg_class i ON i.oid = ix.indexrelid \
                       JOIN pg_class t ON t.oid = ix.indrelid JOIN pg_namespace n ON n.oid = t.relnamespace \
                     WHERE n.nspname = $1 AND t.relname = $2 ORDER BY ix.indisprimary DESC, i.relname",
                    &[Some(require_schema(table.schema.as_deref())?.to_string()), Some(table.name.clone())],
                )
                .await?
            }
            Session::Sqlite(_) => return Err(Error::Unsupported("The table form is for MySQL and PostgreSQL".into())),
        };
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let name = r.first().cloned().flatten()?;
                let unique = r.get(1).cloned().flatten().as_deref() == Some("0");
                let columns = r
                    .get(2)
                    .cloned()
                    .flatten()
                    .unwrap_or_default()
                    .split('\n')
                    .map(str::to_string)
                    .collect();
                let primary = match self {
                    Session::MySql(_) => name == "PRIMARY",
                    _ => r.get(3).cloned().flatten().as_deref() == Some("1"),
                };
                Some(table_design::IndexInfo {
                    name,
                    columns,
                    unique,
                    primary,
                })
            })
            .collect())
    }

    /// The columns of a table as the server keeps them, for the change form.
    pub async fn column_definitions(
        &self,
        table: &TableRef,
    ) -> Result<Vec<table_design::ColumnDefinition>> {
        let rows = match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                s.query_text(
                    "SELECT COLUMN_NAME, CONVERT(COLUMN_TYPE USING utf8mb4), IS_NULLABLE, CONVERT(COLUMN_DEFAULT USING utf8mb4), \
                       CONVERT(EXTRA USING utf8mb4), CONVERT(COLUMN_COMMENT USING utf8mb4), CHARACTER_SET_NAME, COLLATION_NAME, \
                       CASE WHEN EXTRA LIKE '%GENERATED%' AND EXTRA <> 'DEFAULT_GENERATED' AND EXTRA NOT LIKE 'DEFAULT_GENERATED on update%' THEN '1' ELSE '0' END \
                     FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION",
                    &[Some(table.database.clone()), Some(table.name.clone())],
                )
                .await?
            }
            Session::Postgres(s) => {
                s.query_text(
                    &table.database,
                    "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod), CASE WHEN a.attnotnull THEN 'NO' ELSE 'YES' END, \
                       pg_get_expr(d.adbin, d.adrelid), '', col_description(a.attrelid, a.attnum), NULL, NULL, \
                       CASE WHEN a.attidentity <> '' OR a.attgenerated <> '' THEN '1' ELSE '0' END \
                     FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
                       LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                     WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum",
                    &[Some(require_schema(table.schema.as_deref())?.to_string()), Some(table.name.clone())],
                )
                .await?
            }
            Session::Sqlite(_) => return Err(Error::Unsupported("The table form is for MySQL and PostgreSQL".into())),
        };
        let postgres = matches!(self, Session::Postgres(_));
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let at = |i: usize| r.get(i).cloned().flatten();
                let extra = at(4).unwrap_or_default();
                Some(table_design::ColumnDefinition {
                    name: at(0)?,
                    column_type: at(1).unwrap_or_default(),
                    nullable: at(2).as_deref() == Some("YES"),
                    default: at(3),
                    default_expression: postgres || extra.contains("DEFAULT_GENERATED"),
                    extra,
                    comment: at(5).filter(|c| !c.is_empty()),
                    charset: at(6),
                    collation: at(7),
                    generated: at(8).as_deref() == Some("1"),
                })
            })
            .collect())
    }

    /// Structure compare, one side: every base table of `database` (on PostgreSQL of
    /// `schema`) with its columns, indexes and foreign keys, and the names of its views — four
    /// catalogue queries, whatever the number of tables.
    pub async fn structure(&self, database: &str, schema: Option<&str>) -> Result<compare::Shape> {
        let (objects, columns, indexes, keys) = match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                let db = || vec![Some(database.to_string())];
                (
                    s.query_text(
                        "SELECT TABLE_NAME, CASE WHEN TABLE_TYPE = 'BASE TABLE' THEN 't' ELSE 'v' END \
                         FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME",
                        &db(),
                    )
                    .await?,
                    s.query_text(
                        "SELECT c.TABLE_NAME, c.COLUMN_NAME, CONVERT(c.COLUMN_TYPE USING utf8mb4), c.IS_NULLABLE, \
                           CONVERT(c.COLUMN_DEFAULT USING utf8mb4), CONVERT(c.EXTRA USING utf8mb4), \
                           CONVERT(c.COLUMN_COMMENT USING utf8mb4), c.COLLATION_NAME, c.CHARACTER_SET_NAME \
                         FROM information_schema.COLUMNS c JOIN information_schema.TABLES t \
                           ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
                         WHERE c.TABLE_SCHEMA = ? AND t.TABLE_TYPE = 'BASE TABLE' ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION",
                        &db(),
                    )
                    .await?,
                    s.query_text(
                        "SELECT TABLE_NAME, INDEX_NAME, CAST(MIN(NON_UNIQUE) AS CHAR), \
                           GROUP_CONCAT(COALESCE(COLUMN_NAME, '(expression)') ORDER BY SEQ_IN_INDEX SEPARATOR '\n'), \
                           CASE WHEN INDEX_NAME = 'PRIMARY' THEN '1' ELSE '0' END, NULL, \
                           GROUP_CONCAT(COALESCE(CAST(SUB_PART AS CHAR), '') ORDER BY SEQ_IN_INDEX SEPARATOR '\n'), \
                           GROUP_CONCAT(COALESCE(COLLATION, '') ORDER BY SEQ_IN_INDEX SEPARATOR '\n'), MIN(INDEX_TYPE) \
                         FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ? \
                         GROUP BY TABLE_NAME, INDEX_NAME ORDER BY TABLE_NAME, INDEX_NAME = 'PRIMARY' DESC, INDEX_NAME",
                        &db(),
                    )
                    .await?,
                    s.query_text(
                        "SELECT k.TABLE_NAME, k.CONSTRAINT_NAME, GROUP_CONCAT(k.COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR '\n'), \
                           CASE WHEN k.REFERENCED_TABLE_SCHEMA = k.TABLE_SCHEMA THEN k.REFERENCED_TABLE_NAME \
                             ELSE CONCAT(k.REFERENCED_TABLE_SCHEMA, '.', k.REFERENCED_TABLE_NAME) END, \
                           GROUP_CONCAT(k.REFERENCED_COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR '\n'), r.DELETE_RULE, r.UPDATE_RULE \
                         FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
                           ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME AND r.TABLE_NAME = k.TABLE_NAME \
                         WHERE k.TABLE_SCHEMA = ? AND k.REFERENCED_TABLE_NAME IS NOT NULL \
                         GROUP BY k.TABLE_NAME, k.CONSTRAINT_NAME, k.TABLE_SCHEMA, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, r.DELETE_RULE, r.UPDATE_RULE \
                         ORDER BY k.TABLE_NAME, k.CONSTRAINT_NAME",
                        &db(),
                    )
                    .await?,
                )
            }
            Session::Postgres(s) => {
                let ns = vec![Some(require_schema(schema)?.to_string())];
                (
                    s.query_text(
                        database,
                        "SELECT c.relname::text, CASE WHEN c.relkind IN ('r', 'p') THEN 't' ELSE 'v' END \
                         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'v', 'm') AND NOT c.relispartition ORDER BY 1",
                        &ns,
                    )
                    .await?,
                    s.query_text(
                        database,
                        "SELECT c.relname::text, a.attname::text, format_type(a.atttypid, a.atttypmod), \
                           CASE WHEN a.attnotnull THEN 'NO' ELSE 'YES' END, pg_get_expr(d.adbin, d.adrelid), \
                           CASE a.attidentity WHEN 'a' THEN 'identity always' WHEN 'd' THEN 'identity by default' \
                             ELSE CASE WHEN a.attgenerated = 's' THEN 'generated' ELSE '' END END, \
                           col_description(a.attrelid, a.attnum), NULL, NULL, \
                           (SELECT sn.nspname::text FROM pg_depend dep JOIN pg_class sq ON sq.oid = dep.refobjid AND sq.relkind = 'S' \
                              JOIN pg_namespace sn ON sn.oid = sq.relnamespace \
                            WHERE dep.classid = 'pg_attrdef'::regclass AND dep.objid = d.oid ORDER BY 1 LIMIT 1), \
                           (SELECT sq.relname::text FROM pg_depend dep JOIN pg_class sq ON sq.oid = dep.refobjid AND sq.relkind = 'S' \
                            WHERE dep.classid = 'pg_attrdef'::regclass AND dep.objid = d.oid ORDER BY 1 LIMIT 1) \
                         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
                           LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p') AND NOT c.relispartition AND a.attnum > 0 AND NOT a.attisdropped \
                         ORDER BY c.relname, a.attnum",
                        &ns,
                    )
                    .await?,
                    s.query_text(
                        database,
                        "SELECT t.relname::text, i.relname::text, CASE WHEN ix.indisunique THEN '0' ELSE '1' END, \
                           array_to_string(ARRAY(SELECT pg_get_indexdef(ix.indexrelid, k + 1, true) \
                             FROM generate_subscripts(ix.indkey, 1) k WHERE k < ix.indnkeyatts ORDER BY k), E'\n'), \
                           CASE WHEN ix.indisprimary THEN '1' ELSE '0' END, pg_get_expr(ix.indpred, ix.indrelid), \
                           NULL, NULL, NULL, pg_get_indexdef(ix.indexrelid) \
                         FROM pg_index ix JOIN pg_class i ON i.oid = ix.indexrelid \
                           JOIN pg_class t ON t.oid = ix.indrelid JOIN pg_namespace n ON n.oid = t.relnamespace \
                         WHERE n.nspname = $1 AND t.relkind IN ('r', 'p') AND NOT t.relispartition \
                         ORDER BY t.relname, ix.indisprimary DESC, i.relname",
                        &ns,
                    )
                    .await?,
                    s.query_text(
                        database,
                        "SELECT t.relname::text, c.conname::text, \
                           array_to_string(ARRAY(SELECT a.attname FROM unnest(c.conkey) WITH ORDINALITY k(n, o) \
                             JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.n ORDER BY k.o), E'\n'), \
                           CASE WHEN fn.nspname = n.nspname THEN ft.relname::text ELSE fn.nspname || '.' || ft.relname END, \
                           array_to_string(ARRAY(SELECT a.attname FROM unnest(c.confkey) WITH ORDINALITY k(n, o) \
                             JOIN pg_attribute a ON a.attrelid = c.confrelid AND a.attnum = k.n ORDER BY k.o), E'\n'), \
                           c.confdeltype::text, c.confupdtype::text \
                         FROM pg_constraint c JOIN pg_class t ON t.oid = c.conrelid JOIN pg_namespace n ON n.oid = t.relnamespace \
                           JOIN pg_class ft ON ft.oid = c.confrelid JOIN pg_namespace fn ON fn.oid = ft.relnamespace \
                         WHERE c.contype = 'f' AND n.nspname = $1 ORDER BY 1, 2",
                        &ns,
                    )
                    .await?,
                )
            }
            Session::Sqlite(_) => {
                return Err(Error::Unsupported(
                    "Structure compare is for MySQL and PostgreSQL".into(),
                ))
            }
        };
        let at = |r: &Vec<Option<String>>, i: usize| r.get(i).cloned().flatten();
        let list = |r: &Vec<Option<String>>, i: usize| -> Vec<String> {
            at(r, i)
                .unwrap_or_default()
                .split('\n')
                .map(str::to_string)
                .collect()
        };
        let action = |code: Option<String>| -> String {
            match code.unwrap_or_default().as_str() {
                "a" => "NO ACTION".into(),
                "r" => "RESTRICT".into(),
                "c" => "CASCADE".into(),
                "n" => "SET NULL".into(),
                "d" => "SET DEFAULT".into(),
                other => other.to_ascii_uppercase(),
            }
        };
        let postgres = matches!(self, Session::Postgres(_));
        let mut shape = compare::Shape::default();
        for r in &objects {
            let Some(name) = at(r, 0) else { continue };
            if at(r, 1).as_deref() == Some("t") {
                shape.tables.push(compare::TableShape {
                    name,
                    ..Default::default()
                });
            } else {
                shape.views.push(name);
            }
        }
        fn table<'a>(
            tables: &'a mut [compare::TableShape],
            name: &str,
        ) -> Option<&'a mut compare::TableShape> {
            tables.iter_mut().find(|t| t.name == name)
        }
        for r in &columns {
            let (Some(t), Some(name)) = (at(r, 0), at(r, 1)) else {
                continue;
            };
            if let Some(t) = table(&mut shape.tables, &t) {
                let extra = at(r, 5).unwrap_or_default();
                let lower = extra.to_ascii_lowercase();
                let sequence = at(r, 9).zip(at(r, 10));
                let mut default = at(r, 4);
                // A sequence of this schema is named without it: two schemas' own sequences
                // of the same name are alike.
                if let (Some((s, n)), Some(d)) = (&sequence, &default) {
                    if Some(s.as_str()) == schema
                        && d.starts_with("nextval('")
                        && d.ends_with("'::regclass)")
                    {
                        default = Some(format!("nextval('{}'::regclass)", n.replace('\'', "''")));
                    }
                }
                t.columns.push(compare::ColumnShape {
                    name,
                    column_type: at(r, 2).unwrap_or_default(),
                    nullable: at(r, 3).as_deref() == Some("YES"),
                    default,
                    comment: at(r, 6).filter(|c| !c.is_empty()),
                    collation: at(r, 7),
                    charset: at(r, 8),
                    default_expression: postgres || lower.contains("default_generated"),
                    generated: if postgres {
                        lower == "generated"
                    } else {
                        lower.contains("virtual generated") || lower.contains("stored generated")
                    },
                    sequence,
                    extra,
                });
            }
        }
        for r in &indexes {
            let (Some(t), Some(name)) = (at(r, 0), at(r, 1)) else {
                continue;
            };
            if let Some(t) = table(&mut shape.tables, &t) {
                t.indexes.push(compare::IndexShape {
                    name,
                    columns: list(r, 3),
                    unique: at(r, 2).as_deref() == Some("0"),
                    primary: at(r, 4).as_deref() == Some("1"),
                    predicate: at(r, 5),
                    lengths: list(r, 6).iter().map(|l| l.parse().ok()).collect(),
                    descending: list(r, 7).iter().map(|c| c == "D").collect(),
                    method: at(r, 8).unwrap_or_default(),
                    definition: at(r, 9),
                });
            }
        }
        for r in &keys {
            let (Some(t), Some(name)) = (at(r, 0), at(r, 1)) else {
                continue;
            };
            if let Some(t) = table(&mut shape.tables, &t) {
                t.foreign_keys.push(compare::KeyShape {
                    name,
                    columns: list(r, 2),
                    references: at(r, 3).unwrap_or_default(),
                    ref_columns: list(r, 4),
                    on_delete: action(at(r, 5)),
                    on_update: action(at(r, 6)),
                });
            }
        }
        Ok(shape)
    }

    /// The foreign keys of a table.
    pub async fn foreign_keys(
        &self,
        table: &TableRef,
    ) -> Result<Vec<table_design::ForeignKeyInfo>> {
        let rows = match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                s.query_text(
                    "SELECT k.CONSTRAINT_NAME, GROUP_CONCAT(k.COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR '\n'), \
                       k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, \
                       GROUP_CONCAT(k.REFERENCED_COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR '\n'), r.DELETE_RULE, r.UPDATE_RULE \
                     FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
                       ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME AND r.TABLE_NAME = k.TABLE_NAME \
                     WHERE k.TABLE_SCHEMA = ? AND k.TABLE_NAME = ? AND k.REFERENCED_TABLE_NAME IS NOT NULL \
                     GROUP BY k.CONSTRAINT_NAME, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, r.DELETE_RULE, r.UPDATE_RULE ORDER BY 1",
                    &[Some(table.database.clone()), Some(table.name.clone())],
                )
                .await?
            }
            Session::Postgres(s) => {
                s.query_text(
                    &table.database,
                    "SELECT c.conname::text, \
                       array_to_string(ARRAY(SELECT a.attname FROM unnest(c.conkey) WITH ORDINALITY k(n, o) \
                         JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.n ORDER BY k.o), E'\n'), \
                       fn.nspname::text, ft.relname::text, \
                       array_to_string(ARRAY(SELECT a.attname FROM unnest(c.confkey) WITH ORDINALITY k(n, o) \
                         JOIN pg_attribute a ON a.attrelid = c.confrelid AND a.attnum = k.n ORDER BY k.o), E'\n'), \
                       c.confdeltype::text, c.confupdtype::text \
                     FROM pg_constraint c JOIN pg_class t ON t.oid = c.conrelid JOIN pg_namespace n ON n.oid = t.relnamespace \
                       JOIN pg_class ft ON ft.oid = c.confrelid JOIN pg_namespace fn ON fn.oid = ft.relnamespace \
                     WHERE c.contype = 'f' AND n.nspname = $1 AND t.relname = $2 ORDER BY 1",
                    &[Some(require_schema(table.schema.as_deref())?.to_string()), Some(table.name.clone())],
                )
                .await?
            }
            Session::Sqlite(_) => return Err(Error::Unsupported("The table form is for MySQL and PostgreSQL".into())),
        };
        let postgres = matches!(self, Session::Postgres(_));
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let at = |i: usize| r.get(i).cloned().flatten();
                let list = |i: usize| {
                    at(i)
                        .unwrap_or_default()
                        .split('\n')
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                };
                let schema = at(2);
                Some(table_design::ForeignKeyInfo {
                    name: at(0)?,
                    columns: list(1),
                    references: TableRef {
                        database: if postgres {
                            table.database.clone()
                        } else {
                            schema.clone().unwrap_or_default()
                        },
                        schema: if postgres { schema } else { None },
                        name: at(3)?,
                    },
                    ref_columns: list(4),
                    on_delete: at(5).and_then(|a| table_design::FkAction::parse(&a)),
                    on_update: at(6).and_then(|a| table_design::FkAction::parse(&a)),
                })
            })
            .collect())
    }

    /// The statements `alter_table` would run: built with what the server says of the
    /// columns now, which a MySQL change of a column says again.
    pub async fn alter_table_sql(&self, spec: &table_design::AlterTable) -> Result<Vec<String>> {
        self.refuse_sqlserver()?;
        let changes = spec
            .edits
            .iter()
            .any(|e| matches!(e, table_design::TableEdit::ChangeColumn { .. }));
        let current = if changes {
            self.column_definitions(&spec.table).await?
        } else {
            Vec::new()
        };
        table_design::alter_table(self.engine(), spec, &current)
    }

    /// Change a table from the table form. Returns the statements that ran.
    pub async fn alter_table(&self, spec: &table_design::AlterTable) -> Result<Vec<String>> {
        let statements = self.alter_table_sql(spec).await?;
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => s.execute_statement(&statements[0]).await?,
            Session::Postgres(s) => {
                s.execute_on(&spec.table.database, &statements.join(";\n"))
                    .await?
            }
            Session::Sqlite(_) => unreachable!("refused by table_design::alter_table"),
        }
        Ok(statements)
    }

    /// The sessions on the server. Not for SQLite, which has none.
    pub async fn processes(&self) -> Result<Vec<monitor::Process>> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            Session::MySql(s) => s.processes().await,
            Session::Postgres(s) => s.processes().await,
            Session::Sqlite(_) => Err(Error::Unsupported(
                "A SQLite file has no server sessions".into(),
            )),
        }
    }

    /// Stop session `id`'s query, or end the session. Returns the statement that ran.
    pub async fn end_process(&self, id: u64, what: monitor::End) -> Result<String> {
        let sql = monitor::end_sql(self.engine(), id, what)?;
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => s.execute_statement(&sql).await?,
            Session::Postgres(s) => s.signal(&sql).await?,
            Session::Sqlite(_) => unreachable!("refused by monitor::end_sql"),
        }
        Ok(sql)
    }

    pub async fn flush(&self, what: ddl::Flush) -> Result<&'static str> {
        self.refuse_sqlserver()?;
        let sql = ddl::flush(self.engine(), what)?;
        match self {
            Session::MySql(s) => s.execute_statement(sql).await?,
            _ => unreachable!("refused by ddl::flush"),
        }
        Ok(sql)
    }

    /// The statements that would create a table or a view as it is now, and where the text
    /// comes from. Reads only.
    pub async fn table_definition(
        &self,
        table: &TableRef,
        kind: ObjectKind,
    ) -> Result<ddl::Definition> {
        use ddl::DefinitionSource::{Catalogue, File, Server};
        let (sql, source) = match self {
            Session::SqlServer(s) => s.table_definition(table, kind).await?,
            Session::MySql(s) => (s.table_definition(table, kind).await?, Server),
            Session::Postgres(s) => (s.table_definition(table, kind).await?, Catalogue),
            Session::Sqlite(s) => (s.table_definition(table, kind).await?, File),
        };
        Ok(ddl::Definition { sql, source })
    }

    /// A table's definition split around its rows ([`dump::Definition`]), for loading rows
    /// into it. MySQL's `SHOW CREATE TABLE` keeps its foreign keys (the file turns their checks
    /// off) and has no triggers: they are not written.
    pub async fn table_definition_around_rows(
        &self,
        table: &TableRef,
        kind: ObjectKind,
    ) -> Result<dump::Definition> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            Session::MySql(s) => {
                let text = s.table_definition(table, kind).await?;
                Ok(dump::Definition {
                    before_rows: vec![format!("{};", text.trim_end().trim_end_matches(';'))],
                    after_rows: Vec::new(),
                })
            }
            Session::Postgres(s) => s.table_definition_around_rows(table, kind).await,
            Session::Sqlite(s) => s.table_definition_around_rows(table, kind).await,
        }
    }

    /// Rows as a SQL export writes them ([`dump::inserts`]), loaded into `database` under
    /// the export's settings, in one transaction.
    pub async fn load_rows(&self, database: &str, sql: &str) -> Result<()> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            Session::MySql(s) => s.load_rows(database, sql).await,
            Session::Postgres(s) => s.load_rows(database, sql).await,
            Session::Sqlite(s) => s.load_rows(database, sql).await,
        }
    }

    /// One statement of a definition ([`dump::Definition`]) run in `database`: a table, a
    /// foreign key, an index, a trigger (whose body may hold semicolons) or a comment.
    pub async fn run_definition(&self, database: &str, sql: &str) -> Result<()> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            // Foreign key checks off: tables that refer to each other are made in any order.
            Session::MySql(s) => s.define_in(database, sql).await,
            Session::Postgres(s) => s.execute_on(database, sql).await,
            Session::Sqlite(s) => s.execute_statement(database, sql).await,
        }
    }

    /// What a table or a view is tied to, and the facts the server keeps about it.
    pub async fn table_info(&self, table: &TableRef, kind: ObjectKind) -> Result<info::TableInfo> {
        match self {
            Session::MySql(s) => info::mysql(s, table, kind).await,
            Session::Postgres(s) => info::postgres(s, table, kind).await,
            Session::Sqlite(s) => info::sqlite(s, table, kind).await,
            Session::SqlServer(s) => s.table_info(table, kind).await,
        }
    }

    /// One page of a table's rows for a SQL dump ([`dump::page_sql`]): every value whole;
    /// after the key `after` when it is given ([`dump::Cursor`]), else at `offset`.
    pub async fn dump_page(
        &self,
        table: &TableRef,
        meta: &TableMeta,
        computed: &[String],
        offset: u64,
        after: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<Vec<Option<String>>>> {
        self.refuse_sqlserver()?;
        let sql = dump::page_sql(self.engine(), table, meta, computed, offset, after, limit)?;
        self.read_exact(&table.database, &sql).await
    }

    /// A query of the export's reader ([`dump::rows_by_keys_sql`], [`dump::page_sql`]) run in
    /// `database`: on PostgreSQL with dates, intervals and floats in a text every server reads
    /// back the same.
    pub async fn read_exact(&self, database: &str, sql: &str) -> Result<Vec<Vec<Option<String>>>> {
        self.refuse_sqlserver()?;
        match self {
            Session::Postgres(s) => s.query_text_portable(database, sql).await,
            Session::MySql(s) => s.query_text_settled(sql).await,
            _ => self.query_text(database, sql, &[]).await,
        }
    }

    /// The columns of a table the server computes from an expression, which refuse a value:
    /// not identity, serial or auto-increment columns, which a dump writes.
    pub async fn computed_columns(&self, table: &TableRef) -> Result<Vec<String>> {
        let name = Some(table.name.clone());
        let rows = match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                s.query_text(
                    "SELECT COLUMN_NAME FROM information_schema.COLUMNS \
                     WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND GENERATION_EXPRESSION <> ''",
                    &[Some(table.database.clone()), name],
                )
                .await?
            }
            Session::Postgres(s) => {
                s.query_text(
                    &table.database,
                    "SELECT a.attname::text FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
                     JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped \
                       AND a.attgenerated <> ''",
                    &[Some(require_schema(table.schema.as_deref())?.to_string()), name],
                )
                .await?
            }
            Session::Sqlite(s) => {
                s.query_text("SELECT name FROM pragma_table_xinfo(?) WHERE hidden IN (2, 3)", &[name])
                    .await?
            }
        };
        Ok(rows
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .collect())
    }

    /// The procedures, functions and triggers of a database (on PostgreSQL and SQL Server, of
    /// a schema of it).
    pub async fn list_routines(
        &self,
        database: &str,
        schema: Option<&str>,
    ) -> Result<Vec<routines::Routine>> {
        match self {
            Session::MySql(s) => routines::mysql_list(s, database).await,
            Session::Postgres(s) => {
                routines::postgres_list(s, database, require_schema(schema)?).await
            }
            Session::Sqlite(s) => routines::sqlite_list(s, database).await,
            Session::SqlServer(s) => s.list_routines(database, require_schema(schema)?).await,
        }
    }

    /// The text of a procedure, a function or a trigger the listing gave. Read, never run.
    pub async fn routine_definition(
        &self,
        database: &str,
        routine: &routines::Routine,
    ) -> Result<ddl::Definition> {
        let sql = match self {
            Session::MySql(s) => routines::mysql_definition(s, database, routine).await?,
            Session::Postgres(s) => routines::postgres_definition(s, database, routine).await?,
            Session::Sqlite(s) => routines::sqlite_definition(s, database, routine).await?,
            Session::SqlServer(s) => s.routine_definition(database, routine).await?,
        };
        Ok(ddl::Definition {
            sql,
            source: ddl::DefinitionSource::Routine,
        })
    }

    /// The exact statement `table_change` would run, for the form's preview.
    pub fn table_change_sql(&self, change: &ddl::TableChange) -> Result<String> {
        self.refuse_sqlserver()?;
        ddl::table_change(self.engine(), change)
    }

    /// Rename, empty or drop a table or a view. Returns the statement that ran.
    pub async fn table_change(&self, change: &ddl::TableChange) -> Result<String> {
        let sql = self.table_change_sql(change)?;
        let database = &change.table().database;
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => s.execute_statement(&sql).await?,
            // From inside the database that holds the table, not the one the session opened on.
            Session::Postgres(s) => s.execute_on(database, &sql).await?,
            Session::Sqlite(s) => s.execute_statement(database, &sql).await?,
        }
        Ok(sql)
    }

    /// The query of a view as it is kept now, to fill the edit form.
    pub async fn view_select(&self, table: &TableRef) -> Result<String> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            Session::MySql(s) => s.view_select(table).await,
            Session::Postgres(s) => s.view_select(table).await,
            Session::Sqlite(s) => s.view_select(table).await,
        }
    }

    /// The exact statements `save_view` would run, in order, for the form's preview.
    pub fn view_statements_sql(&self, spec: &ddl::ViewSpec) -> Result<Vec<String>> {
        self.refuse_sqlserver()?;
        ddl::view_statements(self.engine(), spec)
    }

    /// Run exactly one statement that returns no rows, in `database`. For a statement that
    /// holds SQL the user wrote, such as a view's query: PuriCat's reading of the text decides
    /// that it is one statement, and here the server decides it too. MySQL gets it as a
    /// prepared statement and PostgreSQL through the extended protocol, and both take one
    /// statement only, so a text that holds a second one is refused whatever the reading of
    /// the text made of it. SQLite runs every statement of a text, so there the text may hold
    /// no semicolon but a final one: without a semicolon, no second statement can follow.
    pub async fn execute_one(&self, database: &str, sql: &str) -> Result<()> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            // With `database` as the default one: that is where MySQL looks for the tables
            // a view's query names without a database.
            Session::MySql(s) => s.execute_in(database, sql).await,
            Session::Postgres(s) => s.execute_one_on(database, sql).await,
            Session::Sqlite(s) => s.execute_one(database, sql).await,
        }
    }

    /// Create a view, or give an existing one another query. Returns the statements that ran.
    pub async fn save_view(&self, spec: &ddl::ViewSpec) -> Result<Vec<String>> {
        let statements = self.view_statements_sql(spec)?;
        let database = &spec.table.database;
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(_) | Session::Postgres(_) => {
                self.execute_one(database, &statements[0]).await?
            }
            // No `OR REPLACE` there: drop and create, both or neither.
            Session::Sqlite(s) => s.execute_all(database, &statements).await?,
        }
        Ok(statements)
    }

    /// Try the query of a view: its first rows, read on a connection of its own through the
    /// read-only path ([`console::Console::read_only`]), so a preview can never write. The
    /// text is checked as the view form checks it, and the query is cancelled on the server
    /// when it takes longer than [`PREVIEW_TIMEOUT`].
    pub async fn preview_select(
        &self,
        database: &str,
        select: &str,
        max_rows: u32,
    ) -> Result<QueryPreview> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let query = ddl::view_query(self.engine(), select)?;
        let mut console = self.open_reader(Some(database)).await?;
        let canceller = console.canceller();
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let running = console.read_only(&query, max_rows, &cancel);
        tokio::pin!(running);
        let result = loop {
            tokio::select! {
                result = &mut running => break result,
                _ = tokio::time::sleep(std::time::Duration::from_millis(150)) => {
                    if !cancel.load(Ordering::Relaxed) && started.elapsed() >= PREVIEW_TIMEOUT {
                        cancel.store(true, Ordering::Relaxed);
                        let _ = canceller.cancel().await;
                    }
                }
            }
        };
        match result {
            Ok((set, capped)) => Ok(QueryPreview {
                result: console::preview(0, &set, capped),
                elapsed_ms: started.elapsed().as_millis() as u64,
            }),
            Err(Error::Conflict(_)) if cancel.load(Ordering::Relaxed) => {
                Err(Error::Unsupported(format!(
                    "The query did not finish within {} seconds and was cancelled",
                    PREVIEW_TIMEOUT.as_secs()
                )))
            }
            Err(e) => Err(e),
        }
    }

    pub async fn list_schemas(&self, database: &str) -> Result<Vec<Namespace>> {
        match self {
            Session::MySql(_) => Err(Error::Unsupported(
                "MySQL has no schemas inside a database".into(),
            )),
            Session::Sqlite(_) => Err(Error::Unsupported(
                "SQLite has no schemas inside a database".into(),
            )),
            Session::Postgres(s) => s.list_schemas(database).await,
            Session::SqlServer(s) => s.list_schemas(database).await,
        }
    }

    pub async fn list_objects(
        &self,
        database: &str,
        schema: Option<&str>,
    ) -> Result<Vec<DbObject>> {
        match self {
            Session::MySql(s) => s.list_objects(database).await,
            Session::Postgres(s) => s.list_objects(database, require_schema(schema)?).await,
            Session::Sqlite(s) => s.list_objects(database).await,
            Session::SqlServer(s) => s.list_objects(database, require_schema(schema)?).await,
        }
    }

    pub async fn describe_table(&self, table: &TableRef) -> Result<TableMeta> {
        match self {
            Session::MySql(s) => s.describe_table(table).await,
            Session::Postgres(s) => s.describe_table(table).await,
            Session::Sqlite(s) => s.describe_table(table).await,
            Session::SqlServer(s) => s.describe_table(table).await,
        }
    }

    /// Read one page of a table. Read-only by construction: only `SELECT` is issued.
    pub async fn fetch_rows(&self, table: &TableRef, req: &PageRequest) -> Result<RowPage> {
        let never = std::sync::atomic::AtomicBool::new(false);
        self.fetch_rows_until_stopped(table, req, &never).await
    }

    /// [`Session::fetch_rows`], which setting `stop` interrupts on the server: the read then
    /// fails with `Conflict`, whatever the server answered.
    pub async fn fetch_rows_until_stopped(
        &self,
        table: &TableRef,
        req: &PageRequest,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<RowPage> {
        if req.limit == 0 || req.limit > MAX_PAGE_SIZE {
            return Err(Error::Invalid(format!(
                "Page size must be between 1 and {MAX_PAGE_SIZE}"
            )));
        }
        let started = Instant::now();
        let meta = self.describe_table(table).await?;
        if meta.columns.is_empty() {
            return Err(Error::NotFound(format!("Table {}", table.name)));
        }
        let order = resolve_order(&meta, req.sort.as_ref())?;
        let filter = filter::where_clause(self.engine(), &meta, &req.filters, req.match_any)?;
        let raw = match self {
            Session::MySql(s) => {
                s.select_page(table, &meta, &filter, &order, req, stop)
                    .await?
            }
            Session::Postgres(s) => {
                s.select_page(table, &meta, &filter, &order, req, stop)
                    .await?
            }
            Session::Sqlite(s) => {
                s.select_page(table, &meta, &filter, &order, req, stop)
                    .await?
            }
            Session::SqlServer(s) => {
                s.select_page(table, &meta, &filter, &order, req, stop)
                    .await?
            }
        };
        Ok(finish_page(meta, raw, order, req, started))
    }

    /// Count the rows of a table that pass `filters` (every row, without filters; with
    /// `match_any`, the rows that pass any one of them). Asked
    /// for, never automatic: on a large table the server reads every row or a whole index.
    /// It runs on a connection of its own, so setting `stop` interrupts it on the server.
    pub async fn count_rows(
        &self,
        table: &TableRef,
        filters: &[filter::Filter],
        match_any: bool,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<RowCount> {
        let started = Instant::now();
        let meta = self.describe_table(table).await?;
        if meta.columns.is_empty() {
            return Err(Error::NotFound(format!("Table {}", table.name)));
        }
        let engine = self.engine();
        let filter = filter::where_clause(engine, &meta, filters, match_any)?;
        if let Session::SqlServer(s) = self {
            return Ok(RowCount {
                count: s.count(table, &filter, stop).await?,
                elapsed_ms: started.elapsed().as_millis() as u64,
            });
        }
        let sql = count_sql(engine, table, &filter)?;
        let answer = self
            .scalar_until_stopped(&table.database, &sql, &filter.params, stop)
            .await?;
        let count = answer.and_then(|t| t.parse().ok()).ok_or_else(|| {
            Error::Database("The server did not answer the count with a number".into())
        })?;
        Ok(RowCount {
            count,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// One text value from `sql`, on a connection of its own, so that setting `stop`
    /// interrupts the statement on the server (the call then fails with `Conflict`).
    async fn scalar_until_stopped(
        &self,
        database: &str,
        sql: &str,
        params: &[String],
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<String>> {
        use std::sync::atomic::Ordering;
        let mut console = self.open_reader(Some(database)).await?;
        let canceller = console.canceller();
        let query = console.text_scalar(sql, params);
        tokio::pin!(query);
        let mut asked = false;
        let answer = loop {
            tokio::select! {
                answer = &mut query => break answer,
                _ = tokio::time::sleep(std::time::Duration::from_millis(100)), if !asked => {
                    if stop.load(Ordering::Relaxed) {
                        asked = true;
                        let _ = canceller.cancel().await;
                    }
                }
            }
        };
        match answer {
            Ok(text) => Ok(text),
            Err(e) if asked && console::is_cancellation(&e) => {
                Err(Error::Conflict("Cancelled".into()))
            }
            Err(e) => Err(Error::database(e)),
        }
    }

    /// Find in database, one table: per column, the rows that hold `text`, and the rows in
    /// which any column does. Reads the whole table once; read-only. `stop` interrupts it.
    pub async fn find_in_table(
        &self,
        table: &TableRef,
        text: &str,
        mode: find::FindMode,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<find::TableFind> {
        self.refuse_sqlserver()?;
        let started = Instant::now();
        find::check_text(text)?;
        let meta = self.describe_table(table).await?;
        if meta.columns.is_empty() {
            return Err(Error::NotFound(format!("Table {}", table.name)));
        }
        let Some(find::TableSearch {
            sql,
            params,
            columns,
        }) = find::table_sql(self.engine(), table, &meta, text, mode)?
        else {
            return Ok(find::TableFind {
                searched: Vec::new(),
                hits: Vec::new(),
                rows: 0,
                elapsed_ms: started.elapsed().as_millis() as u64,
            });
        };
        let answer = self
            .scalar_until_stopped(&table.database, &sql, &params, stop)
            .await?;
        let (hits, rows) = find::read_counts(columns.clone(), answer.as_deref())?;
        Ok(find::TableFind {
            searched: columns,
            hits,
            rows,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Find in database, names: the tables, views and columns of `database` (on PostgreSQL
    /// of `schema`, or of every schema that is not the server's own) whose name contains
    /// `text`, whatever the case.
    pub async fn find_names(
        &self,
        database: &str,
        schema: Option<&str>,
        text: &str,
    ) -> Result<Vec<find::NameHit>> {
        let pattern = find::name_pattern(text)?;
        let sql = find::names_sql(self.engine())?;
        let rows = match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => {
                let db = Some(database.to_string());
                s.query_text(sql, &[db.clone(), Some(pattern.clone()), db, Some(pattern)])
                    .await?
            }
            Session::Postgres(s) => {
                s.query_text(database, sql, &[schema.map(str::to_string), Some(pattern)])
                    .await?
            }
            Session::Sqlite(s) => {
                s.query_text(sql, &[Some(pattern.clone()), Some(pattern)])
                    .await?
            }
        };
        Ok(find::read_names(rows))
    }

    /// Read one cell in full: the row addressed by its complete primary key. Read-only.
    pub async fn fetch_cell(
        &self,
        table: &TableRef,
        key: &[write::CellValue],
        column: &str,
    ) -> Result<CellContent> {
        let meta = self.describe_table(table).await?;
        if meta.columns.is_empty() {
            return Err(Error::NotFound(format!("Table {}", table.name)));
        }
        let col = write::column(&meta, column)?;
        let engine = self.engine();
        let (chars, bytes) = (MAX_FULL_CHARS + 1, MAX_FULL_BYTES + 1);
        let expr = match self {
            Session::SqlServer(_) => sqlserver::cell_expr(col, chars, bytes)?,
            Session::MySql(_) => mysql::cell_expr(col, chars, bytes)?,
            Session::Postgres(_) => postgres::cell_expr(col, chars, bytes)?,
            Session::Sqlite(_) => sqlite::cell_expr(col, chars, bytes)?,
        };
        let mut rows = match self {
            Session::SqlServer(s) => s.cell(table, &meta, &expr, key).await?,
            _ => {
                let (clause, params) = write::row_clause(engine, &meta, key)?;
                let sql = format!(
                    "SELECT {expr} FROM {} WHERE {clause}",
                    write::table_name(engine, table)?
                );
                self.query_text(&table.database, &sql, &params).await?
            }
        };
        if rows.len() != 1 {
            return Err(Error::Conflict(
                "This row is no longer there. Refresh the table.".into(),
            ));
        }
        let Some(mut text) = rows.remove(0).into_iter().next().flatten() else {
            return Ok(CellContent {
                value: None,
                cut: false,
            });
        };
        let binary = col.kind == ValueKind::Binary;
        let limit = if binary {
            MAX_FULL_BYTES * 2
        } else {
            MAX_FULL_CHARS
        };
        let cut = match text.char_indices().nth(limit) {
            Some((at, _)) => {
                text.truncate(at);
                true
            }
            None => false,
        };
        if binary {
            text.insert_str(0, "0x");
        }
        Ok(CellContent {
            value: Some(text),
            cut,
        })
    }

    /// The statements a change set would run, without running them.
    pub async fn plan_changes(
        &self,
        table: &TableRef,
        changes: &write::ChangeSet,
    ) -> Result<Vec<write::Statement>> {
        self.refuse_sqlserver()?;
        let meta = self.describe_table(table).await?;
        if meta.columns.is_empty() {
            return Err(Error::NotFound(format!("Table {}", table.name)));
        }
        write::plan(self.engine(), table, &meta, changes)
    }

    /// Run a change set in one transaction. Either every row change is applied, or none.
    pub async fn apply_changes(
        &self,
        table: &TableRef,
        changes: &write::ChangeSet,
    ) -> Result<write::ApplyResult> {
        let started = Instant::now();
        let statements = self.plan_changes(table, changes).await?;
        match self {
            Session::SqlServer(_) => return Err(not_for_sqlserver()),
            Session::MySql(s) => s.apply(&statements, &|_| true).await?,
            Session::Postgres(s) => s.apply(&table.database, &statements, &|_| true).await?,
            Session::Sqlite(s) => s.apply(&statements, &|_| true).await?,
        }
        Ok(write::tally(
            &statements,
            started.elapsed().as_millis() as u64,
        ))
    }

    pub fn engine(&self) -> Engine {
        match self {
            Session::SqlServer(_) => Engine::Sqlserver,
            Session::MySql(_) => Engine::Mysql,
            Session::Postgres(_) => Engine::Postgres,
            Session::Sqlite(_) => Engine::Sqlite,
        }
    }

    /// A connection of its own for one query tab, on `database` (the default one if `None`).
    pub async fn open_console(&self, database: Option<&str>) -> Result<console::Console> {
        match self {
            Session::SqlServer(s) => Ok(console::Console::sqlserver(
                s.console_connection(database).await?,
            )),
            Session::MySql(s) => s.open_console(database).await,
            Session::Postgres(s) => s.open_console(database).await,
            Session::Sqlite(s) => s.open_console(false).await,
        }
    }

    /// A connection of its own for a caller that must only read (the AI's query tool; see
    /// [`console::Console::read_only`]). On SQLite the file is opened so that the handle
    /// cannot write; the servers are held by a read-only transaction instead. SQL Server has
    /// no read-only transaction to hold a statement in, so it has no reader.
    pub async fn open_reader(&self, database: Option<&str>) -> Result<console::Console> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            Session::Sqlite(s) => s.open_console(true).await,
            _ => self.open_console(database).await,
        }
    }

    /// Keys a pasted row can be matched on: the primary key first, then unique indexes.
    pub async fn unique_keys(&self, table: &TableRef) -> Result<Vec<smart::UniqueKey>> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            Session::MySql(s) => s.unique_keys(table).await,
            Session::Postgres(s) => s.unique_keys(table).await,
            Session::Sqlite(s) => s.unique_keys(table).await,
        }
    }

    /// EXPLAIN for one statement, on a connection of its own on `database` (the tab's own
    /// connection keeps its results for export). `analyze` runs the statement, so only a
    /// statement that reads is accepted. Setting `stop` interrupts it on the server.
    pub async fn explain(
        &self,
        database: Option<&str>,
        sql: &str,
        analyze: bool,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<explain::Plan> {
        use std::sync::atomic::Ordering;
        let engine = self.engine();
        let statement = explain::statement(engine, sql, analyze)?;
        let started = Instant::now();
        let mut console = self.open_reader(database).await?;
        let canceller = console.canceller();
        let options = console::RunOptions {
            max_rows: 10_000,
            change_limit: None,
        };
        let never = std::sync::atomic::AtomicBool::new(false);
        // A server without FORMAT=TREE (MariaDB, MySQL before 8.0.16) gives the classic table.
        let tries: &[bool] = if engine == Engine::Mysql && !analyze {
            &[false, true]
        } else {
            &[false]
        };
        let mut failure = None;
        for &classic in tries {
            let explain_sql = explain::explain_sql(engine, &statement, analyze, classic);
            let (outcome, asked) = {
                let run = console.run(&explain_sql, &options, &never);
                tokio::pin!(run);
                let mut asked = false;
                let outcome = loop {
                    tokio::select! {
                        outcome = &mut run => break outcome,
                        _ = tokio::time::sleep(std::time::Duration::from_millis(100)), if !asked => {
                            if stop.load(Ordering::Relaxed) {
                                asked = true;
                                let _ = canceller.cancel().await;
                            }
                        }
                    }
                };
                (outcome, asked)
            };
            let outcome = outcome?;
            if asked {
                return Err(Error::Conflict("Stopped".into()));
            }
            let Some(first) = outcome.statements.first() else {
                return Err(Error::Database("The server gave no plan".into()));
            };
            if first.status != console::Status::Ok {
                failure = first.message.clone();
                continue;
            }
            let Some(result) = first.results.first() else {
                return Err(Error::Database("The server gave no plan".into()));
            };
            let set = console.result(result.id)?;
            let (text, scans) = explain::read(engine, set, classic);
            return Ok(explain::Plan {
                statement,
                text,
                scans,
                analyzed: analyze,
                elapsed_ms: started.elapsed().as_millis() as u64,
            });
        }
        Err(Error::Database(
            failure.unwrap_or_else(|| "The server gave no plan".into()),
        ))
    }

    /// Copying rows, the reading half: rows `offset..offset + limit` of `table`, the given
    /// columns as the server renders them as text (NULL stays NULL), whole — not shortened as a
    /// grid page is. In the order of the primary key, or of every column read when there is
    /// none, so that one page follows the other.
    pub async fn read_text_page(
        &self,
        table: &TableRef,
        columns: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<Vec<Vec<Option<String>>>> {
        let meta = self.describe_table(table).await?;
        if meta.columns.is_empty() {
            return Err(Error::NotFound(format!("Table {}", table.name)));
        }
        let sql = copy::page_sql(self.engine(), table, &meta, columns, offset, limit)?;
        self.query_text(&table.database, &sql, &[]).await
    }

    async fn query_text(
        &self,
        database: &str,
        sql: &str,
        params: &[Option<String>],
    ) -> Result<Vec<Vec<Option<String>>>> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            Session::MySql(s) => s.query_text(sql, params).await,
            Session::Postgres(s) => s.query_text(database, sql, params).await,
            Session::Sqlite(s) => s.query_text(sql, params).await,
        }
    }

    /// Smart Paste, read-only half: match the pasted rows against the table and say exactly
    /// what running it would do. Also returns the statements, for `apply_paste`.
    async fn prepare_paste(
        &self,
        table: &TableRef,
        request: &smart::PasteRequest,
    ) -> Result<(smart::Analysis, Vec<write::Statement>)> {
        let started = Instant::now();
        let meta = self.describe_table(table).await?;
        if meta.columns.is_empty() {
            return Err(Error::NotFound(format!("Table {}", table.name)));
        }
        let keys = self.unique_keys(table).await?;
        let engine = self.engine();
        let mut draft = smart::Draft::new(engine, &meta, &keys, request)?;
        for (sql, params, rows) in draft.lookups(table)? {
            let found = self.query_text(&table.database, &sql, &params).await?;
            draft.matched(&rows, found);
        }
        let (mut analysis, changes) = draft.finish();
        // Rows with a problem never reach the change set. They stop the run, unless the
        // request says to leave them out and run the rest.
        let blocked = !analysis.problems.is_empty()
            || (analysis.counts.problems > 0 && !request.skip_problems);
        let nothing = changes.updates.is_empty() && changes.inserts.is_empty();
        let statements = if blocked || nothing {
            Vec::new()
        } else {
            write::plan_keyed(engine, table, &meta, &request.key, &changes)?
        };
        analysis.elapsed_ms = started.elapsed().as_millis() as u64;
        Ok((analysis, statements))
    }

    pub async fn analyze_paste(
        &self,
        table: &TableRef,
        request: &smart::PasteRequest,
    ) -> Result<smart::Analysis> {
        self.refuse_sqlserver()?;
        Ok(self.prepare_paste(table, request).await?.0)
    }

    /// Smart Paste, write half. The table is analysed again; if the outcome is not exactly the
    /// one the user approved (`expected`, the preview's fingerprint), nothing runs. Every UPDATE also carries the
    /// optimistic check on the values seen by this fresh analysis.
    pub async fn apply_paste(
        &self,
        table: &TableRef,
        request: &smart::PasteRequest,
        expected: &str,
        keep_going: &(dyn Fn(usize) -> bool + Send + Sync),
    ) -> Result<write::ApplyResult> {
        let started = Instant::now();
        let (analysis, statements) = self.prepare_paste(table, request).await?;
        if let Some(problem) = analysis.problems.first() {
            return Err(Error::Invalid(problem.clone()));
        }
        if analysis.fingerprint != expected {
            return Err(Error::Conflict(
                "The table changed since the preview, so the result would be different. Preview again before running.".into(),
            ));
        }
        if analysis.counts.problems > 0 && !request.skip_problems {
            return Err(Error::Invalid(
                "Some pasted rows have problems. Fix them and preview again.".into(),
            ));
        }
        if statements.is_empty() {
            return Err(Error::Invalid("There is nothing to save".into()));
        }
        self.run_statements(&table.database, &statements, keep_going)
            .await?;
        Ok(write::tally(
            &statements,
            started.elapsed().as_millis() as u64,
        ))
    }

    /// Statements in one transaction: all of them, or none.
    async fn run_statements(
        &self,
        database: &str,
        statements: &[write::Statement],
        keep_going: &(dyn Fn(usize) -> bool + Send + Sync),
    ) -> Result<()> {
        match self {
            Session::SqlServer(_) => Err(not_for_sqlserver()),
            Session::MySql(s) => s.apply(statements, keep_going).await,
            Session::Postgres(s) => s.apply(database, statements, keep_going).await,
            Session::Sqlite(s) => s.apply(statements, keep_going).await,
        }
    }

    /// A large import, one batch: the rows are analysed as a paste is, and what can be written
    /// is, in one transaction. A row the analysis finds a problem with is reported; so is a row
    /// the server refuses, which `OnProblem::Skip` finds by writing the batch again one row per
    /// transaction. `OnProblem::Stop` writes nothing of a batch with such a row. Batches
    /// already written stay: each is its own transaction. Setting `stop` rolls this batch
    /// back (the call then fails with `Conflict`).
    pub async fn import_batch(
        &self,
        table: &TableRef,
        request: &smart::PasteRequest,
        on_problem: smart::OnProblem,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<smart::BatchOutcome> {
        use std::sync::atomic::Ordering;
        let started = Instant::now();
        let request = smart::PasteRequest {
            skip_problems: true,
            ..request.clone()
        };
        let (analysis, statements) = self.prepare_paste(table, &request).await?;
        if let Some(problem) = analysis.problems.first() {
            return Err(Error::Invalid(problem.clone()));
        }
        let mut out = smart::BatchOutcome {
            unchanged: analysis.counts.unchanged,
            unmatched: analysis.counts.unmatched,
            failed: analysis
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.status.is_problem())
                .map(|(row, r)| smart::FailedRow {
                    row,
                    status: Some(r.status),
                    message: r.message.clone(),
                })
                .collect(),
            ..Default::default()
        };
        let finish = |mut out: smart::BatchOutcome| {
            out.elapsed_ms = started.elapsed().as_millis() as u64;
            Ok(out)
        };
        if on_problem == smart::OnProblem::Stop && !out.failed.is_empty() {
            out.stopped = true;
            return finish(out);
        }
        if statements.is_empty() {
            return finish(out);
        }
        let owners = smart::statement_rows(&analysis);
        if owners.len() != statements.len() {
            return Err(Error::Database(
                "The import could not tell which row each statement writes".into(),
            ));
        }
        let keep_going = |_: usize| !stop.load(Ordering::Relaxed);
        let cancelled = || {
            Err(Error::Conflict(
                "Stopped. This batch was rolled back.".into(),
            ))
        };
        let count = |out: &mut smart::BatchOutcome, done: &[write::Statement]| {
            for s in done {
                match s.kind {
                    write::StatementKind::Insert => out.inserted += 1,
                    write::StatementKind::Update => out.updated += 1,
                    write::StatementKind::Delete => {}
                }
            }
        };
        match self
            .run_statements(&table.database, &statements, &keep_going)
            .await
        {
            Ok(()) => count(&mut out, &statements),
            Err(_) if stop.load(Ordering::Relaxed) => return cancelled(),
            Err(e) if on_problem == smart::OnProblem::Stop => return Err(e),
            Err(_) => {
                // Which rows the server refuses: each on its own. A stop now leaves the rows
                // already written; the others are reported as not written.
                let unwritten = |row: usize| smart::FailedRow {
                    row,
                    status: None,
                    message: Some(STOPPED_ROW.into()),
                };
                let mut rest = statements.iter().zip(&owners);
                while let Some((statement, &row)) = rest.next() {
                    let result = if stop.load(Ordering::Relaxed) {
                        None
                    } else {
                        Some(
                            self.run_statements(
                                &table.database,
                                std::slice::from_ref(statement),
                                &keep_going,
                            )
                            .await,
                        )
                    };
                    match result {
                        Some(Ok(())) => count(&mut out, std::slice::from_ref(statement)),
                        Some(Err(_)) | None if stop.load(Ordering::Relaxed) => {
                            out.cancelled = true;
                            out.failed.push(unwritten(row));
                            out.failed.extend(rest.by_ref().map(|(_, &r)| unwritten(r)));
                        }
                        Some(Err(e)) => out.failed.push(smart::FailedRow {
                            row,
                            status: None,
                            message: Some(e.to_string()),
                        }),
                        None => unreachable!("only a stop skips a row"),
                    }
                }
                out.failed.sort_by_key(|f| f.row);
            }
        }
        finish(out)
    }

    pub async fn close(&self) {
        match self {
            Session::SqlServer(s) => s.close().await,
            Session::MySql(s) => s.close().await,
            Session::Postgres(s) => s.close().await,
            Session::Sqlite(s) => s.close().await,
        }
    }
}

/// Why a row of a large import's batch was not written when the import was stopped part-way.
const STOPPED_ROW: &str = "Not written: the import was stopped";

/// Open one connection within `timeout`, report the driver's own error, and close it.
async fn probe<C, F>(timeout: std::time::Duration, connecting: F) -> Result<()>
where
    C: sqlx::Connection,
    F: std::future::Future<Output = std::result::Result<C, sqlx::Error>>,
{
    match tokio::time::timeout(timeout, connecting).await {
        Ok(Ok(conn)) => {
            let _ = conn.close().await;
            Ok(())
        }
        Ok(Err(e)) => Err(Error::database(e)),
        Err(_) => Err(Error::Database(format!(
            "No response from the server after {} seconds",
            timeout.as_secs()
        ))),
    }
}

fn require_schema(schema: Option<&str>) -> Result<&str> {
    schema
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::Invalid("A schema is required for this engine".into()))
}

/// `(column, descending)` pairs for ORDER BY.
pub(crate) type Order = Vec<(String, bool)>;

/// A caller-chosen sort column must exist; otherwise page by primary key so that
/// OFFSET paging is stable. Without either, the order is the server's.
/// Polls `work` until it ends (`Some`) or `stop` is set (`None`: `work` has not ended, and
/// the caller tells the server to stop it). The flag is looked at every 100 ms.
pub(crate) async fn unless_stopped<F: std::future::Future>(
    mut work: std::pin::Pin<&mut F>,
    stop: &std::sync::atomic::AtomicBool,
) -> Option<F::Output> {
    loop {
        tokio::select! {
            out = &mut work => return Some(out),
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    return None;
                }
            }
        }
    }
}

/// How a read that was stopped ends, as a stopped count does.
pub(crate) fn cancelled() -> Error {
    Error::Conflict("Cancelled".into())
}

fn resolve_order(meta: &TableMeta, sort: Option<&SortSpec>) -> Result<Order> {
    let mut order: Order = Vec::new();
    if let Some(sort) = sort {
        if !meta.columns.iter().any(|c| c.name == sort.column) {
            return Err(Error::Invalid(format!(
                "Unknown sort column: {}",
                sort.column
            )));
        }
        order.push((sort.column.clone(), sort.descending));
    }
    for pk in &meta.primary_key {
        if !order.iter().any(|(c, _)| c == pk) {
            order.push((pk.clone(), false));
        }
    }
    Ok(order)
}

/// Apply the preview limits and detect whether another page exists.
fn finish_page(
    meta: TableMeta,
    mut rows: Vec<Vec<Option<String>>>,
    order: Order,
    req: &PageRequest,
    started: Instant,
) -> RowPage {
    // Adapters fetch `limit + 1` rows.
    let has_more = rows.len() > req.limit as usize;
    rows.truncate(req.limit as usize);

    let mut truncated = Vec::new();
    for (r, row) in rows.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            let Some(text) = cell else { continue };
            let binary = meta.columns[c].kind == ValueKind::Binary;
            // Adapters fetch one unit more than the limit so truncation is detectable.
            let limit = if binary {
                MAX_BINARY_BYTES * 2
            } else {
                MAX_CELL_CHARS
            };
            if let Some((cut, _)) = text.char_indices().nth(limit) {
                text.truncate(cut);
                truncated.push([r as u32, c as u32]);
            }
            if binary {
                text.insert_str(0, "0x");
            }
        }
    }

    RowPage {
        columns: meta.columns,
        rows,
        truncated,
        primary_key: meta.primary_key,
        estimated_rows: meta.estimated_rows,
        offset: req.offset,
        has_more,
        ordered_by: order.into_iter().map(|(c, _)| c).collect(),
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, kind: ValueKind, pk: bool) -> ColumnMeta {
        ColumnMeta {
            name: name.into(),
            data_type: "x".into(),
            kind,
            nullable: true,
            default: None,
            primary_key: pk,
            generated: false,
            editable: true,
            base_type: "x".into(),
        }
    }

    fn meta() -> TableMeta {
        TableMeta {
            columns: vec![
                col("id", ValueKind::Number, true),
                col("note", ValueKind::Text, false),
                col("blob", ValueKind::Binary, false),
            ],
            primary_key: vec!["id".into()],
            estimated_rows: None,
        }
    }

    #[test]
    fn the_count_statement_per_engine() {
        let filter = filter::Where {
            sql: " WHERE x = ?".into(),
            params: vec!["1".into()],
        };
        let table = TableRef {
            database: "shop".into(),
            schema: Some("pub\"lic".into()),
            name: "or`ders".into(),
        };
        assert_eq!(
            count_sql(Engine::Mysql, &table, &filter).unwrap(),
            "SELECT CAST(COUNT(*) AS CHAR) FROM `shop`.`or``ders` WHERE x = ?"
        );
        assert_eq!(
            count_sql(Engine::Postgres, &table, &filter::Where::default()).unwrap(),
            "SELECT COUNT(*)::text FROM \"pub\"\"lic\".\"or`ders\""
        );
        let main = TableRef {
            database: "main".into(),
            schema: None,
            name: "orders".into(),
        };
        assert_eq!(
            count_sql(Engine::Sqlite, &main, &filter).unwrap(),
            "SELECT CAST(COUNT(*) AS TEXT) FROM \"main\".\"orders\" WHERE x = ?"
        );
    }

    #[test]
    fn order_defaults_to_primary_key_and_validates_sort() {
        assert_eq!(
            resolve_order(&meta(), None).unwrap(),
            vec![("id".into(), false)]
        );
        let sort = SortSpec {
            column: "note".into(),
            descending: true,
        };
        assert_eq!(
            resolve_order(&meta(), Some(&sort)).unwrap(),
            vec![("note".into(), true), ("id".into(), false)]
        );
        let bad = SortSpec {
            column: "note; DROP TABLE x".into(),
            descending: false,
        };
        assert!(matches!(
            resolve_order(&meta(), Some(&bad)),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn page_limits_and_truncation() {
        let long = "ก".repeat(MAX_CELL_CHARS + 1); // multi-byte: must cut on a char boundary
        let rows = vec![
            vec![
                Some("1".into()),
                Some(long),
                Some("ab".repeat(MAX_BINARY_BYTES + 1)),
            ],
            vec![Some("2".into()), None, Some("00ff".into())],
            vec![Some("3".into()), Some("x".into()), None],
        ];
        let req = PageRequest {
            offset: 40,
            limit: 2,
            sort: None,
            filters: Vec::new(),
            match_any: false,
        };
        let page = finish_page(
            meta(),
            rows,
            vec![("id".into(), false)],
            &req,
            Instant::now(),
        );

        assert!(page.has_more);
        assert_eq!(page.rows.len(), 2);
        assert_eq!(page.offset, 40);
        assert_eq!(page.ordered_by, vec!["id"]);
        assert_eq!(page.truncated, vec![[0, 1], [0, 2]]);
        assert_eq!(
            page.rows[0][1].as_ref().unwrap().chars().count(),
            MAX_CELL_CHARS
        );
        assert_eq!(
            page.rows[0][2].as_ref().unwrap().len(),
            2 + MAX_BINARY_BYTES * 2
        );
        assert_eq!(page.rows[1][1], None);
        assert_eq!(page.rows[1][2].as_deref(), Some("0x00ff"));
    }
}
