//! SQL Server, through `tiberius` ([ADR 0032](../../../../docs/adr/0032-sql-server.md)).
//!
//! This slice connects (directly or through an SSH tunnel), lists databases, schemas,
//! tables and views, describes a table, and reads pages of its rows as text. Nothing here
//! writes, and there is no SQL console for SQL Server yet.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use futures_util::TryStreamExt;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, QueryItem, ToSql};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

mod definition;
mod info;
mod routines;

use super::filter::Where;
use super::write::CellValue;
use super::{
    ident, Capabilities, ColumnMeta, DbObject, Namespace, ObjectKind, Order, PageRequest,
    TableMeta, TableRef, ValueKind, MAX_BINARY_BYTES, MAX_CELL_CHARS,
};
use crate::model::{ConnectionProfile, TlsMode};
use crate::{Error, Result};

pub const CAPABILITIES: Capabilities = Capabilities {
    schemas: true,
    // Most DDL can be rolled back in SQL Server.
    transactional_ddl: true,
    // SQL Server has OUTPUT, not RETURNING.
    returning: false,
};

/// SQL Server 2012 (11.0) is the first with `OFFSET … FETCH`, which pages rely on.
const MIN_MAJOR: u32 = 11;
const MAX_CONNECTIONS: usize = 4;
const SYSTEM_DATABASES: &[&str] = &["master", "model", "msdb", "tempdb"];
const SYSTEM_SCHEMAS: &[&str] = &["sys", "INFORMATION_SCHEMA", "guest"];

pub(super) type Conn = Client<Compat<TcpStream>>;

pub struct SqlServerSession {
    config: Config,
    timeout: Duration,
    tls: TlsMode,
    /// Connections not in use. At most `MAX_CONNECTIONS` exist at once.
    idle: Mutex<Vec<Conn>>,
    permits: Semaphore,
    /// The SSH tunnel the connections dial through, kept open with the session.
    tunnel: Option<Box<crate::ssh::Tunnel>>,
}

/// One connection taken from the session; back to the idle list when dropped, unless the
/// connection failed below the SQL level.
struct Lease<'a> {
    session: &'a SqlServerSession,
    conn: Option<Conn>,
    broken: bool,
    _permit: tokio::sync::SemaphorePermit<'a>,
}

impl Lease<'_> {
    fn conn(&mut self) -> &mut Conn {
        self.conn
            .as_mut()
            .expect("a lease holds its connection until dropped")
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let (false, Some(conn)) = (self.broken, self.conn.take()) {
            if let Ok(mut idle) = self.session.idle.lock() {
                idle.push(conn);
            }
        }
    }
}

impl SqlServerSession {
    /// `named_host` is the database's host as the profile names it: through a tunnel the
    /// profile's host is the tunnel's local end, and a certificate is checked against this.
    pub async fn connect(
        profile: &ConnectionProfile,
        password: Option<&str>,
        tunnel: Option<crate::ssh::Tunnel>,
        named_host: &str,
    ) -> Result<Self> {
        let timeout = Duration::from_secs(profile.connect_timeout_secs as u64);
        let config = config(profile, password, named_host, timeout);
        // Connect once before anything else, to report the real reason it failed.
        let first = match Box::pin(open(&config, timeout, profile.tls)).await {
            Ok(conn) => conn,
            Err(e) => {
                return Err(match &tunnel {
                    Some(t) => t.explain_failed_connect(e).await,
                    None => e,
                })
            }
        };
        let session = SqlServerSession {
            config,
            timeout,
            tls: profile.tls,
            idle: Mutex::new(vec![first]),
            permits: Semaphore::new(MAX_CONNECTIONS),
            tunnel: tunnel.map(Box::new),
        };
        let (version, major) = session.product_version().await?;
        if major < MIN_MAJOR {
            return Err(Error::Unsupported(format!(
                "This server is SQL Server {version}. PuriCat needs SQL Server 2012 (11.0) or later"
            )));
        }
        Ok(session)
    }

    /// A connection of its own for a query tab, on `database`. Not from the pool: the tab's
    /// session state (`USE`, `SET`, temporary tables, a transaction) must stay its own.
    pub(super) async fn console_connection(&self, database: Option<&str>) -> Result<Conn> {
        let mut conn = Box::pin(open(&self.config, self.timeout, self.tls)).await?;
        if let Some(db) = database {
            let quoted = ident::sqlserver(db)?;
            conn.simple_query(format!("USE {quoted}"))
                .await
                .map_err(error)?
                .into_results()
                .await
                .map_err(error)?;
        }
        Ok(conn)
    }

    async fn lease(&self) -> Result<Lease<'_>> {
        let permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| Error::Database("The connection was closed".into()))?;
        let pooled = self.idle.lock().ok().and_then(|mut idle| idle.pop());
        let conn = match pooled {
            Some(conn) => conn,
            // Boxed: the driver's connect is a large future, and would otherwise be part of
            // every session call's own, on the stack of whoever awaits it.
            None => Box::pin(open(&self.config, self.timeout, self.tls)).await?,
        };
        Ok(Lease {
            session: self,
            conn: Some(conn),
            broken: false,
            _permit: permit,
        })
    }

    /// Rows of text: every column of `sql` must be text, or a number that `text_of` reads.
    async fn rows(&self, sql: &str, params: &[&dyn ToSql]) -> Result<Vec<Vec<Option<String>>>> {
        let mut lease = self.lease().await?;
        let result = read_rows(lease.conn(), sql, params).await;
        if let Err(e) = &result {
            lease.broken = below_sql(e);
        }
        result.map_err(error)
    }

    async fn first_text(&self, sql: &str, params: &[&dyn ToSql]) -> Result<Option<String>> {
        Ok(self
            .rows(sql, params)
            .await?
            .into_iter()
            .next()
            .and_then(|row| row.into_iter().next().flatten()))
    }

    /// `"16.0.4335.5"` and its major version.
    async fn product_version(&self) -> Result<(String, u32)> {
        let version = self
            .first_text(
                "SELECT CONVERT(nvarchar(128), SERVERPROPERTY('ProductVersion'))",
                &[],
            )
            .await?
            .unwrap_or_default();
        let major = major(&version);
        Ok((version, major))
    }

    /// The release, build and edition: `2022 (16.0.4335.5) Developer Edition (64-bit)`; the
    /// engine's name goes before it where it is shown, as for the other engines.
    pub async fn version(&self) -> Result<String> {
        let (number, major) = self.product_version().await?;
        let edition = self
            .first_text(
                "SELECT CONVERT(nvarchar(128), SERVERPROPERTY('Edition'))",
                &[],
            )
            .await?
            .unwrap_or_default();
        let release = match major {
            11 => "2012",
            12 => "2014",
            13 => "2016",
            14 => "2017",
            15 => "2019",
            16 => "2022",
            17 => "2025",
            _ => "",
        };
        let version = if release.is_empty() {
            format!("{number} {edition}")
        } else {
            format!("{release} ({number}) {edition}")
        };
        Ok(version.trim().to_string())
    }

    /// Whether this session is encrypted. Reading it needs `VIEW SERVER STATE` (2019 and
    /// earlier) or `VIEW SERVER PERFORMANCE STATE`; without it, not reported.
    pub async fn tls(&self) -> Result<Option<bool>> {
        let answer = self
            .first_text(
                "SELECT CONVERT(nvarchar(10), encrypt_option) FROM sys.dm_exec_connections \
                 WHERE session_id = @@SPID",
                &[],
            )
            .await;
        Ok(match answer {
            Ok(Some(v)) => Some(v.eq_ignore_ascii_case("TRUE")),
            _ => None,
        })
    }

    pub async fn list_databases(&self) -> Result<Vec<Namespace>> {
        let rows = self
            .rows(
                "SELECT name FROM sys.databases WHERE HAS_DBACCESS(name) = 1 ORDER BY name",
                &[],
            )
            .await?;
        let mut out: Vec<Namespace> = rows
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .map(|name| Namespace {
                system: SYSTEM_DATABASES.contains(&name.to_ascii_lowercase().as_str()),
                name,
            })
            .collect();
        out.sort_by(|a, b| {
            (a.system, a.name.to_lowercase()).cmp(&(b.system, b.name.to_lowercase()))
        });
        Ok(out)
    }

    /// The schemas of a database, without the fixed database roles' schemas.
    pub async fn list_schemas(&self, database: &str) -> Result<Vec<Namespace>> {
        let db = ident::sqlserver(database)?;
        let rows = self
            .rows(
                &format!("SELECT name FROM {db}.sys.schemas WHERE schema_id < 16384 ORDER BY name"),
                &[],
            )
            .await?;
        let mut out: Vec<Namespace> = rows
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .map(|name| Namespace {
                system: SYSTEM_SCHEMAS.contains(&name.as_str()),
                name,
            })
            .collect();
        out.sort_by(|a, b| {
            (a.system, a.name.to_lowercase()).cmp(&(b.system, b.name.to_lowercase()))
        });
        Ok(out)
    }

    pub async fn list_objects(&self, database: &str, schema: &str) -> Result<Vec<DbObject>> {
        let db = ident::sqlserver(database)?;
        let rows = self
            .rows(
                &format!(
                    "SELECT o.name, CONVERT(nvarchar(2), o.type) FROM {db}.sys.all_objects o \
                     JOIN {db}.sys.schemas s ON s.schema_id = o.schema_id \
                     WHERE s.name = @P1 AND o.type IN ('U', 'V') ORDER BY o.name"
                ),
                &[&schema],
            )
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let mut r = r.into_iter();
                let name = r.next().flatten()?;
                let kind = match r.next().flatten().as_deref().map(str::trim) {
                    Some("U") => ObjectKind::Table,
                    _ => ObjectKind::View,
                };
                Some(DbObject { name, kind })
            })
            .collect())
    }

    pub async fn describe_table(&self, table: &TableRef) -> Result<TableMeta> {
        let schema = super::require_schema(table.schema.as_deref())?;
        let db = ident::sqlserver(&table.database)?;
        // OBJECT_ID takes the three-part name as text, quoted the same way.
        let object = format!(
            "{db}.{}.{}",
            ident::sqlserver(schema)?,
            ident::sqlserver(&table.name)?
        );
        let rows = self
            .rows(
                &format!(
                    "SELECT c.name, ut.name, COALESCE(st.name, ut.name), \
                       CONVERT(nvarchar(10), c.max_length), CONVERT(nvarchar(10), c.precision), \
                       CONVERT(nvarchar(10), c.scale), CONVERT(nvarchar(1), c.is_nullable), \
                       dc.definition, CONVERT(nvarchar(1), c.is_identity), \
                       CONVERT(nvarchar(1), c.is_computed), CONVERT(nvarchar(1), ut.is_assembly_type), \
                       CONVERT(nvarchar(1), CASE WHEN pk.column_id IS NULL THEN 0 ELSE 1 END) \
                     FROM {db}.sys.columns c \
                     LEFT JOIN {db}.sys.types ut ON ut.user_type_id = c.user_type_id \
                     LEFT JOIN {db}.sys.types st ON st.user_type_id = c.system_type_id \
                     LEFT JOIN {db}.sys.default_constraints dc ON dc.object_id = c.default_object_id \
                     LEFT JOIN ( \
                       SELECT ic.column_id FROM {db}.sys.indexes i \
                       JOIN {db}.sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
                       WHERE i.object_id = OBJECT_ID(@P1) AND i.is_primary_key = 1 \
                     ) pk ON pk.column_id = c.column_id \
                     WHERE c.object_id = OBJECT_ID(@P1) ORDER BY c.column_id"
                ),
                &[&object.as_str()],
            )
            .await?;
        let mut columns = Vec::with_capacity(rows.len());
        for r in rows {
            let field = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
            let number = |i: usize| field(i).parse::<i64>().unwrap_or(0);
            let flag = |i: usize| field(i) == "1";
            // An alias type is not in `sys.types` for an account without a permission on
            // it: the column is then described by the system type it is made of.
            let user_type = field(1);
            let system_type = field(2).to_ascii_lowercase();
            let clr = flag(10);
            let data_type = if user_type.is_empty() || user_type.eq_ignore_ascii_case(&system_type)
            {
                spelled(&system_type, number(3), number(4), number(5))
            } else {
                // An alias type: the name it was declared with.
                user_type.clone()
            };
            let kind = if clr {
                ValueKind::Other
            } else {
                value_kind(&system_type)
            };
            let generated = flag(8) || flag(9) || system_type == "timestamp";
            columns.push(ColumnMeta {
                name: field(0),
                data_type,
                kind,
                nullable: flag(6),
                default: r.get(7).cloned().flatten(),
                primary_key: flag(11),
                generated,
                // Rows are read only in this version.
                editable: false,
                base_type: if clr { user_type } else { system_type },
            });
        }
        let primary_key = self.primary_key(&db, &object).await?;
        let estimated_rows = self
            .first_text(
                &format!(
                    "SELECT CONVERT(nvarchar(30), SUM(p.rows)) FROM {db}.sys.partitions p \
                     WHERE p.object_id = OBJECT_ID(@P1) AND p.index_id IN (0, 1)"
                ),
                &[&object.as_str()],
            )
            .await?
            .and_then(|n| n.parse().ok());
        Ok(TableMeta {
            columns,
            primary_key,
            estimated_rows,
        })
    }

    /// Primary key columns in key order.
    async fn primary_key(&self, db: &str, object: &str) -> Result<Vec<String>> {
        let rows = self
            .rows(
                &format!(
                    "SELECT c.name FROM {db}.sys.indexes i \
                     JOIN {db}.sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
                     JOIN {db}.sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
                     WHERE i.object_id = OBJECT_ID(@P1) AND i.is_primary_key = 1 ORDER BY ic.key_ordinal"
                ),
                &[&object],
            )
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .collect())
    }

    /// `exprs` of the row whose primary key is `key` (as the page showed it), as text.
    pub async fn cell(
        &self,
        table: &TableRef,
        meta: &TableMeta,
        expr: &str,
        key: &[CellValue],
    ) -> Result<Vec<Vec<Option<String>>>> {
        let (clause, values) = key_clause(meta, key)?;
        let sql = format!("SELECT {expr} FROM {} WHERE {clause}", name(table)?);
        let params: Vec<&dyn ToSql> = values.iter().map(|v| v as &dyn ToSql).collect();
        self.rows(&sql, &params).await
    }

    pub async fn select_page(
        &self,
        table: &TableRef,
        meta: &TableMeta,
        filter: &Where,
        order: &Order,
        req: &PageRequest,
        stop: &AtomicBool,
    ) -> Result<Vec<Vec<Option<String>>>> {
        let sql = page_sql(table, meta, filter, order)?;
        let offset = req.offset as i64;
        let fetch = req.limit as i64 + 1;
        // The filter's values are `@P1…`; the page's offset and size come after them.
        let mut params: Vec<&dyn ToSql> = filter.params.iter().map(|v| v as &dyn ToSql).collect();
        params.push(&offset);
        params.push(&fetch);
        self.rows_until_stopped(&sql, &params, stop).await
    }

    /// [`rows`](Self::rows), which setting `stop` cancels on the server: the call then
    /// fails with `Conflict`.
    async fn rows_until_stopped(
        &self,
        sql: &str,
        params: &[&dyn ToSql],
        stop: &AtomicBool,
    ) -> Result<Vec<Vec<Option<String>>>> {
        let mut lease = self.lease().await?;
        if stop.load(Ordering::Relaxed) {
            return Err(super::cancelled());
        }
        let answer = {
            let reading = read_rows(lease.conn(), sql, params);
            tokio::pin!(reading);
            super::unless_stopped(reading.as_mut(), stop).await
        };
        match answer {
            // The request is still running on the server: tell it to stop, and wait for it.
            None => {
                if lease.conn().cancel_query().await.is_err() {
                    lease.broken = true;
                }
                Err(super::cancelled())
            }
            Some(Err(e)) => {
                lease.broken = below_sql(&e);
                Err(error(e))
            }
            Some(Ok(rows)) => Ok(rows),
        }
    }

    /// The rows of a table that pass `filter` (every row, without one), counted by the
    /// server. Setting `stop` cancels it there.
    pub async fn count(&self, table: &TableRef, filter: &Where, stop: &AtomicBool) -> Result<u64> {
        let sql = format!(
            "SELECT CONVERT(nvarchar(30), COUNT_BIG(*)) FROM {}{}",
            name(table)?,
            filter.sql
        );
        let params: Vec<&dyn ToSql> = filter.params.iter().map(|v| v as &dyn ToSql).collect();
        self.rows_until_stopped(&sql, &params, stop)
            .await?
            .into_iter()
            .next()
            .and_then(|r| r.into_iter().next().flatten())
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| {
                Error::Database("The server did not answer the count with a number".into())
            })
    }

    /// The SSH tunnel the session reaches its server through, if any.
    pub(crate) fn tunnel(&self) -> Option<&crate::ssh::Tunnel> {
        self.tunnel.as_deref()
    }

    /// Let go of the idle connections: they went through an `ssh` that has ended, and are
    /// used without being tried first.
    pub(crate) fn forget_idle(&self) {
        if let Ok(mut idle) = self.idle.lock() {
            idle.clear();
        }
    }

    pub async fn close(&self) {
        let conns: Vec<Conn> = match self.idle.lock() {
            Ok(mut idle) => idle.drain(..).collect(),
            Err(_) => Vec::new(),
        };
        for conn in conns {
            let _ = conn.close().await;
        }
    }
}

fn config(
    profile: &ConnectionProfile,
    password: Option<&str>,
    named_host: &str,
    timeout: Duration,
) -> Config {
    let mut config = Config::new();
    config.host(&profile.host);
    config.port(profile.port);
    config.authentication(AuthMethod::sql_server(
        &profile.username,
        password.unwrap_or_default(),
    ));
    if let Some(db) = &profile.database {
        config.database(db);
    }
    config.application_name("PuriCat");
    config.handshake_timeout(Some(timeout));
    // Half of a character outside the BMP (an emoji) becomes U+FFFD instead of failing the
    // whole result: the server cuts a preview by UTF-16 units, so it can end inside one, and
    // old rows can hold half of one.
    config.lossy_utf16_decoding(true);
    // SQL Server encrypts the login in every case, so a certificate is always presented.
    // Without "verify", it is not checked, as with the other engines' `prefer` and `require`
    // (servers commonly use the self-signed certificate they made themselves).
    match profile.tls {
        TlsMode::Disable => {
            config.encryption(EncryptionLevel::Off);
            config.trust_cert();
        }
        TlsMode::Prefer => {
            config.encryption(EncryptionLevel::On);
            config.trust_cert();
        }
        TlsMode::Require => {
            config.encryption(EncryptionLevel::Required);
            config.trust_cert();
        }
        // The driver always checks the name too; through a tunnel, against the host the
        // profile names rather than the tunnel's local end.
        TlsMode::VerifyCa | TlsMode::VerifyFull => {
            config.encryption(EncryptionLevel::Required);
            if let Some(ca) = &profile.tls_ca_path {
                config.trust_cert_ca(ca);
            }
            config.hostname_in_certificate(named_host);
        }
    }
    config
}

/// One new connection, within `timeout`.
async fn open(config: &Config, timeout: Duration, tls: TlsMode) -> Result<Conn> {
    let connecting = async {
        let tcp = TcpStream::connect(config.get_addr())
            .await
            .map_err(|e| Error::Database(e.to_string()))?;
        let _ = tcp.set_nodelay(true);
        Client::connect(config.clone(), tcp.compat_write())
            .await
            .map_err(|e| connect_error(e, tls))
    };
    match tokio::time::timeout(timeout, connecting).await {
        Ok(result) => result,
        Err(_) => Err(Error::Database(format!(
            "No response from the server after {} seconds",
            timeout.as_secs()
        ))),
    }
}

async fn read_rows(
    conn: &mut Conn,
    sql: &str,
    params: &[&dyn ToSql],
) -> std::result::Result<Vec<Vec<Option<String>>>, tiberius::error::Error> {
    let mut stream = if params.is_empty() {
        conn.simple_query(sql).await?
    } else {
        conn.query(sql, params).await?
    };
    let mut out = Vec::new();
    while let Some(item) = stream.try_next().await? {
        if let QueryItem::Row(row) = item {
            out.push(row.cells().map(|(_, data)| text_of(data)).collect());
        }
    }
    Ok(out)
}

/// A value as text, as SQL Server's own tools write it. Pages ask the server to render nearly
/// every column as text; a query tab's values come as they are stored, and are written here:
/// floating point numbers in their shortest exact form, decimals and `money` with every
/// stored digit, times with as many fractional digits as their type keeps, binaries as hex.
pub(super) fn text_of(data: &ColumnData<'_>) -> Option<String> {
    match data {
        ColumnData::String(v) => v.as_ref().map(|s| s.to_string()),
        ColumnData::F64(v) => v.map(|n| n.to_string()),
        ColumnData::F32(v) => v.map(|n| n.to_string()),
        ColumnData::I64(v) => v.map(|n| n.to_string()),
        ColumnData::I32(v) => v.map(|n| n.to_string()),
        ColumnData::I16(v) => v.map(|n| n.to_string()),
        ColumnData::U8(v) => v.map(|n| n.to_string()),
        ColumnData::Bit(v) => v.map(|b| if b { "1" } else { "0" }.to_string()),
        ColumnData::Binary(v) => v.as_ref().map(|b| {
            use std::fmt::Write;
            b.iter()
                .fold(String::with_capacity(b.len() * 2), |mut s, byte| {
                    let _ = write!(s, "{byte:02X}");
                    s
                })
        }),
        ColumnData::Guid(v) => v.map(|g| g.to_string().to_uppercase()),
        ColumnData::Numeric(v) => v.map(|n| decimal_text(n.value(), n.scale())),
        ColumnData::Xml(v) => v.as_ref().map(|x| x.to_string()),
        ColumnData::DateTime(v) => v.map(|t| {
            // 1/300 of a second, shown in milliseconds as the server rounds them (.003, .007).
            let fragments = t.seconds_fragments();
            let millis = (fragments % 300 * 10 + 1) / 3;
            format!(
                "{} {}.{millis:03}",
                day_text(1900, t.days() as i64),
                clock_text(fragments as u64 / 300)
            )
        }),
        // Minutes since midnight, whatever the driver calls them.
        ColumnData::SmallDateTime(v) => v.map(|t| {
            format!(
                "{} {}",
                day_text(1900, t.days() as i64),
                clock_text(t.seconds_fragments() as u64 * 60)
            )
        }),
        ColumnData::Date(v) => v.map(|d| day_text(1, d.days() as i64)),
        ColumnData::Time(v) => v.map(|t| time_text(t.increments(), t.scale())),
        ColumnData::DateTime2(v) => v.map(|t| {
            format!(
                "{} {}",
                day_text(1, t.date().days() as i64),
                time_text(t.time().increments(), t.time().scale())
            )
        }),
        ColumnData::DateTimeOffset(v) => v.map(|t| {
            // Stored in UTC, shown in the time of its offset, as the server writes it.
            let (date, time, offset) = (t.datetime2().date(), t.datetime2().time(), t.offset());
            let unit = 10u64.pow(time.scale() as u32);
            let per_day = 86_400 * unit as i128;
            let local = date.days() as i128 * per_day
                + time.increments() as i128
                + offset as i128 * 60 * unit as i128;
            let (days, increments) = (local.div_euclid(per_day), local.rem_euclid(per_day));
            let sign = if offset < 0 { '-' } else { '+' };
            let minutes = offset.unsigned_abs();
            format!(
                "{} {} {sign}{:02}:{:02}",
                day_text(1, days as i64),
                time_text(increments as u64, time.scale()),
                minutes / 60,
                minutes % 60
            )
        }),
    }
}

/// A decimal from its digits and scale: `12345` at scale 2 is `123.45`.
fn decimal_text(value: i128, scale: u8) -> String {
    let sign = if value < 0 { "-" } else { "" };
    let digits = value.unsigned_abs().to_string();
    let scale = scale as usize;
    if scale == 0 {
        return format!("{sign}{digits}");
    }
    let padded = format!("{digits:0>width$}", width = scale + 1);
    let (whole, fraction) = padded.split_at(padded.len() - scale);
    format!("{sign}{whole}.{fraction}")
}

/// `yyyy-mm-dd`, `days` after the first of January of `year`.
fn day_text(year: i32, days: i64) -> String {
    use chrono::Datelike;
    match chrono::NaiveDate::from_ymd_opt(year, 1, 1)
        .and_then(|first| first.checked_add_signed(chrono::Duration::days(days)))
    {
        Some(d) => format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()),
        None => format!("(day {days} after {year}-01-01)"),
    }
}

/// `hh:mi:ss` from seconds since midnight.
fn clock_text(seconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// A `time` of `scale` fractional digits: `increments` of 10^-scale seconds since midnight.
fn time_text(increments: u64, scale: u8) -> String {
    let unit = 10u64.pow(scale as u32);
    let clock = clock_text(increments / unit);
    if scale == 0 {
        clock
    } else {
        format!(
            "{clock}.{:0width$}",
            increments % unit,
            width = scale as usize
        )
    }
}

/// A result column's type as SQL Server names it. The driver keeps the type, not its length,
/// precision or scale; a nullable `smalldatetime` arrives as a `datetime` and a nullable
/// `smallmoney` as `money`.
pub(super) fn type_name(column: tiberius::ColumnType) -> &'static str {
    use tiberius::ColumnType as T;
    match column {
        T::Null => "null",
        T::Bit | T::Bitn => "bit",
        T::Int1 => "tinyint",
        T::Int2 => "smallint",
        T::Int4 | T::Intn => "int",
        T::Int8 => "bigint",
        T::Datetime4 => "smalldatetime",
        T::Datetime | T::Datetimen => "datetime",
        T::Float4 => "real",
        T::Float8 | T::Floatn => "float",
        T::Money => "money",
        T::Money4 => "smallmoney",
        T::Guid => "uniqueidentifier",
        T::Decimaln => "decimal",
        T::Numericn => "numeric",
        T::Daten => "date",
        T::Timen => "time",
        T::Datetime2 => "datetime2",
        T::DatetimeOffsetn => "datetimeoffset",
        T::BigVarBin => "varbinary",
        T::BigBinary => "binary",
        T::BigVarChar => "varchar",
        T::BigChar => "char",
        T::NVarchar => "nvarchar",
        T::NChar => "nchar",
        T::Xml => "xml",
        // hierarchyid, geometry, geography: their bytes.
        T::Udt => "udt",
        T::Text => "text",
        T::Image => "image",
        T::NText => "ntext",
        T::SSVariant => "sql_variant",
    }
}

/// `[database].[schema].[table]`.
fn name(table: &TableRef) -> Result<String> {
    let schema = super::require_schema(table.schema.as_deref())?;
    Ok(format!(
        "{}.{}.{}",
        ident::sqlserver(&table.database)?,
        ident::sqlserver(schema)?,
        ident::sqlserver(&table.name)?
    ))
}

fn page_sql(table: &TableRef, meta: &TableMeta, filter: &Where, order: &Order) -> Result<String> {
    let mut exprs = Vec::with_capacity(meta.columns.len());
    for c in &meta.columns {
        // One unit more than the preview shows, so a cut value can be told from a short one.
        exprs.push(cell_expr(c, MAX_CELL_CHARS + 1, MAX_BINARY_BYTES + 1)?);
    }
    let mut parts = Vec::with_capacity(order.len());
    for (col, desc) in order {
        parts.push(format!(
            "{}{}",
            ident::sqlserver(col)?,
            if *desc { " DESC" } else { "" }
        ));
    }
    // OFFSET needs an ORDER BY; without a sort or a key, the order is the server's.
    let order_by = if parts.is_empty() {
        "(SELECT NULL)".to_string()
    } else {
        parts.join(", ")
    };
    let after = filter.params.len();
    Ok(format!(
        "SELECT {} FROM {}{} ORDER BY {order_by} OFFSET @P{} ROWS FETCH NEXT @P{} ROWS ONLY",
        exprs.join(", "),
        name(table)?,
        filter.sql,
        after + 1,
        after + 2
    ))
}

/// `[id] = CONVERT(int, @P1) AND …`: the row with this primary key. Each value is the text
/// the page showed, turned back into the column's type so that the key's index is used.
fn key_clause(meta: &TableMeta, key: &[CellValue]) -> Result<(String, Vec<String>)> {
    if meta.primary_key.is_empty() {
        return Err(Error::Unsupported(
            "This table has no primary key, so one row cannot be addressed".into(),
        ));
    }
    let mut parts = Vec::with_capacity(meta.primary_key.len());
    let mut values = Vec::with_capacity(meta.primary_key.len());
    for (i, pk) in meta.primary_key.iter().enumerate() {
        let c = meta
            .columns
            .iter()
            .find(|c| &c.name == pk)
            .ok_or_else(|| Error::NotFound(format!("Column {pk}")))?;
        let value = key
            .iter()
            .find(|v| &v.column == pk)
            .and_then(|v| v.value.as_deref())
            .ok_or_else(|| Error::Invalid(format!("The row's key has no value for {pk}")))?;
        let p = format!("@P{}", i + 1);
        let col = ident::sqlserver(pk)?;
        let base = c.base_type.as_str();
        // An alias type is spelled with its own name, which CONVERT does not take.
        let system = c.data_type == base || c.data_type.starts_with(&format!("{base}("));
        parts.push(match base {
            "char" | "varchar" | "nchar" | "nvarchar" => format!("{col} = {p}"),
            "datetime" => format!("{col} = CONVERT(datetime, {p}, 121)"),
            "smalldatetime" => format!("{col} = CONVERT(smalldatetime, {p}, 120)"),
            "binary" | "varbinary" | "timestamp" => {
                format!("{col} = CONVERT(varbinary(max), {p}, 2)")
            }
            "tinyint" | "smallint" | "int" | "bigint" | "decimal" | "numeric" | "float"
            | "real" | "money" | "smallmoney" | "bit" | "uniqueidentifier" | "date" | "time"
            | "datetime2" | "datetimeoffset"
                if system =>
            {
                format!("{col} = CONVERT({}, {p})", c.data_type)
            }
            // Anything else is compared as the page rendered it: slower, but exact.
            _ => format!(
                "{} = {p}",
                cell_expr(c, super::MAX_CELL_CHARS + 1, super::MAX_BINARY_BYTES + 1)?
            ),
        });
        let value = match base {
            "binary" | "varbinary" | "timestamp" => value.trim_start_matches("0x"),
            _ => value,
        };
        values.push(value.to_string());
    }
    Ok((parts.join(" AND "), values))
}

/// The major version of `"16.0.4335.5"`; 0 when it cannot be read.
fn major(version: &str) -> u32 {
    version
        .split('.')
        .next()
        .and_then(|m| m.trim().parse().ok())
        .unwrap_or(0)
}

/// One column as the text the grid shows, rendered by the server: at most `chars`
/// characters, or `bytes` bytes as hex. `float` and `real` come as numbers (`text_of`).
pub(super) fn cell_expr(c: &ColumnMeta, chars: usize, bytes: usize) -> Result<String> {
    let col = ident::sqlserver(&c.name)?;
    Ok(match c.base_type.as_str() {
        "float" | "real" => col,
        "binary" | "varbinary" | "image" | "timestamp" => {
            format!("CONVERT(varchar(max), SUBSTRING({col}, 1, {bytes}), 2)")
        }
        _ => format!("LEFT({}, {chars})", shown_text(c)?),
    })
}

/// The whole of a value as the text the grid shows, rendered by the server, for the types
/// [`cell_expr`] renders there: not `float` and `real` (the grid writes those itself), nor
/// binary types (the grid shows hex).
pub(crate) fn shown_text(c: &ColumnMeta) -> Result<String> {
    let col = ident::sqlserver(&c.name)?;
    Ok(match c.base_type.as_str() {
        // `121` keeps the milliseconds; the default style would print `Dec 10 2026  9:15PM`.
        "datetime" => format!("CONVERT(nvarchar(max), {col}, 121)"),
        "smalldatetime" => format!("CONVERT(nvarchar(max), {col}, 120)"),
        // Four decimal places, as stored; the default style rounds to two.
        "money" | "smallmoney" => format!("CONVERT(nvarchar(max), {col}, 2)"),
        _ if c.kind == ValueKind::Other && !is_plain_other(&c.base_type) => {
            // CLR types (hierarchyid, geometry, geography): their own text form.
            format!("{col}.ToString()")
        }
        _ => format!("CONVERT(nvarchar(max), {col})"),
    })
}

/// Text types a filter compares as they are. `text` and `ntext` take no `=` or `<` (the
/// server refuses the comparison), and `xml` not even `LIKE`: those are compared as
/// [`shown_text`].
pub(crate) fn is_plain_text(base_type: &str) -> bool {
    matches!(
        base_type,
        "char" | "varchar" | "nchar" | "nvarchar" | "sysname"
    )
}

/// What a filter compares a column with, for `value` bound as `p`: the value converted to a
/// type the column compares with exactly, so that a stored `1.50` is found by `1.5` and
/// an index on the column can be used. `None`: the column is compared as [`shown_text`].
///
/// The types are wider than the column's own, so that "less than 99999999999" on an `int`
/// or on a `decimal(12,2)` is a comparison and not an overflow, and so that `1.555` is not
/// rounded into a `decimal(12,2)` it then equals: a decimal value keeps every digit it was
/// written with. Dates are read in the forms the grid shows, whatever the session's
/// language. A value the type cannot hold is refused here when that can be told from its
/// text, and otherwise by the server, with its own message.
pub(crate) fn filter_value(c: &ColumnMeta, p: &str, value: &str) -> Result<Option<String>> {
    let text = value.trim();
    let refuse = |what: &str| {
        Err(Error::Invalid(format!(
            "“{value}” is not {what}, and column {} holds those",
            c.name
        )))
    };
    Ok(Some(match c.base_type.as_str() {
        "tinyint" | "smallint" | "int" | "bigint" => {
            if plain_decimal(text) != Some(0) {
                return refuse("a whole number");
            }
            format!("CONVERT(bigint, {p})")
        }
        "decimal" | "numeric" | "money" | "smallmoney" => {
            let Some(scale) = plain_decimal(text) else {
                return refuse("a number written in digits (like 12.50)");
            };
            if scale > 38 {
                return refuse("a number of at most 38 decimal places");
            }
            format!("CONVERT(decimal(38,{scale}), {p})")
        }
        // A `real` compared with a `float` is widened, and 0.1 as a real is not 0.1.
        "float" | "real" => {
            if !super::filter::is_number(text) {
                return refuse("a number");
            }
            format!("CONVERT({}, {p})", c.base_type)
        }
        // CONVERT takes any number for a bit, and makes 2 a 1; the grid shows 1 and 0.
        "bit" => {
            if !["0", "1", "true", "false"]
                .iter()
                .any(|b| text.eq_ignore_ascii_case(b))
            {
                return refuse("1, 0, true or false");
            }
            format!("CONVERT(bit, {p})")
        }
        // Styles 121 and 120 are the grid's forms; 126 is the same with a `T` between date
        // and time. Without a style, `datetime` reads `2026-12-10 21:15` by the language.
        "datetime" | "smalldatetime" => {
            let style = if text.contains('T') {
                126
            } else if c.base_type == "datetime" {
                121
            } else {
                120
            };
            format!("CONVERT({}, {p}, {style})", c.base_type)
        }
        // The newer types read ISO dates the same in every language; without a precision
        // they hold the most digits.
        "date" | "time" | "datetime2" | "datetimeoffset" | "uniqueidentifier" => {
            format!("CONVERT({}, {p})", c.base_type)
        }
        base if is_plain_text(base) => p.to_string(),
        _ => return Ok(None),
    }))
}

/// The number of decimal places of a number written in digits (`12`, `-0.50`, `.5`), or
/// `None` for anything else, an exponent included.
fn plain_decimal(text: &str) -> Option<usize> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let all = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match digits.split_once('.') {
        None => all(digits).then_some(0),
        Some((whole, fraction)) => {
            ((whole.is_empty() || all(whole)) && all(fraction)).then_some(fraction.len())
        }
    }
}

/// Types of the `Other` kind that convert to text directly.
fn is_plain_other(base_type: &str) -> bool {
    matches!(base_type, "sql_variant")
}

/// The type as SQL Server spells it in a definition.
fn spelled(system_type: &str, max_length: i64, precision: i64, scale: i64) -> String {
    let length = |per_char: i64| {
        if max_length == -1 {
            "max".to_string()
        } else {
            (max_length / per_char).to_string()
        }
    };
    match system_type {
        "char" | "varchar" | "binary" | "varbinary" => format!("{system_type}({})", length(1)),
        "nchar" | "nvarchar" => format!("{system_type}({})", length(2)),
        "decimal" | "numeric" => format!("{system_type}({precision},{scale})"),
        "datetime2" | "time" | "datetimeoffset" => format!("{system_type}({scale})"),
        other => other.to_string(),
    }
}

pub(super) fn value_kind(system_type: &str) -> ValueKind {
    match system_type {
        "tinyint" | "smallint" | "int" | "bigint" | "decimal" | "numeric" | "float" | "real"
        | "money" | "smallmoney" => ValueKind::Number,
        "char" | "varchar" | "nchar" | "nvarchar" | "text" | "ntext" | "uniqueidentifier"
        | "xml" | "sysname" => ValueKind::Text,
        "bit" => ValueKind::Bool,
        "date" | "time" | "datetime" | "datetime2" | "smalldatetime" | "datetimeoffset" => {
            ValueKind::Temporal
        }
        "binary" | "varbinary" | "image" | "timestamp" => ValueKind::Binary,
        "json" => ValueKind::Json,
        _ => ValueKind::Other,
    }
}

/// The connection itself failed, rather than the server refusing a statement.
pub(super) fn below_sql(e: &tiberius::error::Error) -> bool {
    !matches!(e, tiberius::error::Error::Server(_))
}

pub(super) fn error(e: tiberius::error::Error) -> Error {
    use tiberius::error::Error as E;
    Error::Database(match e {
        E::Server(token) => token.message().to_string(),
        E::Io { message, .. } => message,
        other => other.to_string(),
    })
}

/// What a failed connect says, in the terms of the connection form.
fn connect_error(e: tiberius::error::Error, tls: TlsMode) -> Error {
    use tiberius::error::Error as E;
    match e {
        E::Tls(message) => {
            // The driver's own text goes on to name its API; keep only its first sentence.
            let reason = message
                .split(". ")
                .next()
                .unwrap_or(&message)
                .trim_end_matches('.');
            let advice = if matches!(tls, TlsMode::VerifyCa | TlsMode::VerifyFull) {
                " Many SQL Servers use a certificate they made themselves, which cannot be \
                 verified: choose “Require” to encrypt without checking it, or give the file of \
                 the CA that signed it."
            } else {
                ""
            };
            Error::Database(format!("TLS with the server failed: {reason}.{advice}"))
        }
        E::Routing { host, port } => Error::Unsupported(format!(
            "The server sent PuriCat on to {host}:{port}, which this version does not follow: \
             connect to that address directly"
        )),
        other => error(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, base_type: &str, kind: ValueKind) -> ColumnMeta {
        ColumnMeta {
            name: name.into(),
            data_type: base_type.into(),
            kind,
            nullable: true,
            default: None,
            primary_key: false,
            generated: false,
            editable: false,
            base_type: base_type.into(),
        }
    }

    #[test]
    fn a_page_asks_the_server_for_text_and_pages_with_offset() {
        let meta = TableMeta {
            columns: vec![
                column("id", "int", ValueKind::Number),
                column("when", "datetime", ValueKind::Temporal),
                column("price", "money", ValueKind::Number),
                column("ratio", "float", ValueKind::Number),
                column("da]ta", "varbinary", ValueKind::Binary),
                column("place", "geography", ValueKind::Other),
                column("any", "sql_variant", ValueKind::Other),
            ],
            primary_key: vec!["id".into()],
            estimated_rows: None,
        };
        let table = TableRef {
            database: "shop".into(),
            schema: Some("dbo".into()),
            name: "orders".into(),
        };
        let sql = page_sql(&table, &meta, &Where::default(), &vec![("id".into(), true)]).unwrap();
        assert_eq!(
            sql,
            "SELECT LEFT(CONVERT(nvarchar(max), [id]), 1001), \
             LEFT(CONVERT(nvarchar(max), [when], 121), 1001), \
             LEFT(CONVERT(nvarchar(max), [price], 2), 1001), [ratio], \
             CONVERT(varchar(max), SUBSTRING([da]]ta], 1, 25), 2), \
             LEFT([place].ToString(), 1001), LEFT(CONVERT(nvarchar(max), [any]), 1001) \
             FROM [shop].[dbo].[orders] ORDER BY [id] DESC OFFSET @P1 ROWS FETCH NEXT @P2 ROWS ONLY"
        );
        // Without a key or a sort, OFFSET still needs an ORDER BY.
        let unordered = page_sql(&table, &meta, &Where::default(), &Vec::new()).unwrap();
        assert!(
            unordered.contains("ORDER BY (SELECT NULL) OFFSET"),
            "{unordered}"
        );
        // A filter's values come first; the page's offset and size are numbered after them.
        let filter = Where {
            sql: " WHERE [id] = CONVERT(bigint, @P1) OR [id] = CONVERT(bigint, @P2)".into(),
            params: vec!["1".into(), "2".into()],
        };
        let filtered = page_sql(&table, &meta, &filter, &Vec::new()).unwrap();
        assert!(
            filtered.ends_with(
                "FROM [shop].[dbo].[orders] WHERE [id] = CONVERT(bigint, @P1) OR [id] = \
                 CONVERT(bigint, @P2) ORDER BY (SELECT NULL) OFFSET @P3 ROWS FETCH NEXT @P4 ROWS ONLY"
            ),
            "{filtered}"
        );
    }

    #[test]
    fn a_filter_value_is_converted_to_a_type_that_compares_exactly() {
        let value = |base: &str, text: &str| {
            filter_value(&column("c", base, value_kind(base)), "@P1", text)
        };
        let typed = |base: &str, text: &str| value(base, text).unwrap().unwrap();
        // Whole numbers as bigint: "less than 99999999999" on an int is not an overflow.
        assert_eq!(typed("int", "42"), "CONVERT(bigint, @P1)");
        assert_eq!(typed("tinyint", "-3"), "CONVERT(bigint, @P1)");
        for bad in ["1.5", "1e5", "abc", "", "1."] {
            assert!(value("int", bad).is_err(), "{bad}");
        }
        // Decimals keep every digit written: 1.555 is not rounded into a decimal(12,2).
        assert_eq!(typed("decimal", "1.555"), "CONVERT(decimal(38,3), @P1)");
        assert_eq!(typed("money", "12.5"), "CONVERT(decimal(38,1), @P1)");
        assert_eq!(typed("numeric", ".5"), "CONVERT(decimal(38,1), @P1)");
        assert_eq!(typed("numeric", "-7"), "CONVERT(decimal(38,0), @P1)");
        let refused = value("decimal", "1e5").unwrap_err().to_string();
        assert!(
            refused.contains("“1e5” is not a number written in digits (like 12.50), and column c"),
            "{refused}"
        );
        assert!(value("decimal", &format!("0.{}", "1".repeat(39))).is_err());
        // A real stays a real: 0.1 widened to a float is not the float 0.1.
        assert_eq!(typed("real", "0.1"), "CONVERT(real, @P1)");
        assert_eq!(typed("float", "1e-3"), "CONVERT(float, @P1)");
        assert!(value("float", "nan").is_err());
        // A bit is what the grid shows, or true and false; CONVERT would make 2 a 1.
        assert_eq!(typed("bit", "TRUE"), "CONVERT(bit, @P1)");
        assert!(value("bit", "2").is_err());
        // Dates in the grid's forms, whatever the session's language.
        assert_eq!(
            typed("datetime", "2026-12-10 21:15:00.123"),
            "CONVERT(datetime, @P1, 121)"
        );
        assert_eq!(
            typed("datetime", "2026-12-10T21:15:00"),
            "CONVERT(datetime, @P1, 126)"
        );
        assert_eq!(
            typed("smalldatetime", "2026-12-10 21:15:00"),
            "CONVERT(smalldatetime, @P1, 120)"
        );
        assert_eq!(typed("datetime2", "2026-12-10"), "CONVERT(datetime2, @P1)");
        assert_eq!(
            typed("uniqueidentifier", "6F9619FF-8B86-D011-B42D-00C04FC964FF"),
            "CONVERT(uniqueidentifier, @P1)"
        );
        // Text is compared as itself, except the types the server compares only as text.
        assert_eq!(typed("nvarchar", "ก"), "@P1");
        for shown in ["text", "ntext", "xml", "geography", "sql_variant"] {
            assert_eq!(value(shown, "x").unwrap(), None, "{shown}");
        }
    }

    #[test]
    fn types_are_spelled_as_in_a_definition() {
        assert_eq!(spelled("nvarchar", 100, 0, 0), "nvarchar(50)");
        assert_eq!(spelled("varchar", -1, 0, 0), "varchar(max)");
        assert_eq!(spelled("decimal", 9, 12, 3), "decimal(12,3)");
        assert_eq!(spelled("datetime2", 8, 27, 7), "datetime2(7)");
        assert_eq!(spelled("int", 4, 10, 0), "int");
        assert_eq!(value_kind("bit"), ValueKind::Bool);
        assert_eq!(value_kind("datetimeoffset"), ValueKind::Temporal);
        assert_eq!(value_kind("hierarchyid"), ValueKind::Other);
    }

    #[test]
    fn numbers_read_as_text_keep_every_digit() {
        assert_eq!(text_of(&ColumnData::F64(Some(0.1))).as_deref(), Some("0.1"));
        assert_eq!(text_of(&ColumnData::F32(Some(0.1))).as_deref(), Some("0.1"));
        assert_eq!(
            text_of(&ColumnData::F64(Some(123456.789))).as_deref(),
            Some("123456.789")
        );
        assert_eq!(text_of(&ColumnData::F64(None)), None);
        assert_eq!(
            text_of(&ColumnData::Binary(Some(vec![1, 0xAB].into()))).as_deref(),
            Some("01AB")
        );
    }

    /// Each case was compared with the server's own `CONVERT` in `live_sqlserver_console.rs`.
    #[test]
    fn dates_times_and_decimals_read_as_the_server_writes_them() {
        use tiberius::time::{Date, DateTime, DateTime2, DateTimeOffset, SmallDateTime, Time};
        let since = |y, m, d, from: i32| {
            (chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap()
                - chrono::NaiveDate::from_ymd_opt(from, 1, 1).unwrap())
            .num_days()
        };
        let text = |data: ColumnData<'static>| text_of(&data).unwrap();
        let day = since(2026, 12, 10, 1900) as i32;
        let evening = 76_500; // 21:15:00, in seconds

        // datetime: 1/300 s, written in milliseconds as the server rounds them.
        for (fragments, shown) in [(1, "003"), (2, "007"), (299, "997"), (37, "123")] {
            assert_eq!(
                text(ColumnData::DateTime(Some(DateTime::new(
                    day,
                    evening * 300 + fragments
                )))),
                format!("2026-12-10 21:15:00.{shown}")
            );
        }
        assert_eq!(
            text(ColumnData::DateTime(Some(DateTime::new(-1, 337)))),
            "1899-12-31 00:00:01.123"
        );
        // smalldatetime: minutes.
        assert_eq!(
            text(ColumnData::SmallDateTime(Some(SmallDateTime::new(
                day as u16,
                21 * 60 + 15
            )))),
            "2026-12-10 21:15:00"
        );
        assert_eq!(text(ColumnData::Date(Some(Date::new(0)))), "0001-01-01");
        // time(n) and datetime2(n): n fractional digits, none at 0.
        assert_eq!(
            text(ColumnData::Time(Some(Time::new(765_001_234_567, 7)))),
            "21:15:00.1234567"
        );
        assert_eq!(
            text(ColumnData::Time(Some(Time::new(76_509, 0)))),
            "21:15:09"
        );
        assert_eq!(
            text(ColumnData::Time(Some(Time::new(76_509_500, 3)))),
            "21:15:09.500"
        );
        let on = |y, m, d| Date::new(since(y, m, d, 1) as u32);
        assert_eq!(
            text(ColumnData::DateTime2(Some(DateTime2::new(
                on(9999, 12, 31),
                Time::new(863_999_999_999, 7)
            )))),
            "9999-12-31 23:59:59.9999999"
        );
        // datetimeoffset: stored in UTC, written in the time of its offset.
        let offset = |y, m, d, increments, scale, minutes| {
            text(ColumnData::DateTimeOffset(Some(DateTimeOffset::new(
                DateTime2::new(on(y, m, d), Time::new(increments, scale)),
                minutes,
            ))))
        };
        assert_eq!(
            offset(2026, 12, 31, 594_001_234_567, 7, 420),
            "2026-12-31 23:30:00.1234567 +07:00"
        );
        assert_eq!(
            offset(2025, 12, 31, 72_000, 0, 420),
            "2026-01-01 03:00:00 +07:00"
        );
        assert_eq!(
            offset(2026, 6, 1, 63_000, 0, -330),
            "2026-06-01 12:00:00 -05:30"
        );

        // Decimals and money with every stored digit.
        for (value, scale, shown) in [
            (12_345, 2, "123.45"),
            (-5, 1, "-0.5"),
            (0, 2, "0.00"),
            (123, 0, "123"),
            (1, 5, "0.00001"),
            (-1, 4, "-0.0001"),
            (9_223_372_036_854_775_807, 4, "922337203685477.5807"),
            (-9_223_372_036_854_775_808, 4, "-922337203685477.5808"),
        ] {
            assert_eq!(decimal_text(value, scale), shown);
        }
    }

    #[test]
    fn a_row_is_found_by_its_key_in_the_keys_own_type() {
        let mut amount = column("amount", "decimal", ValueKind::Number);
        amount.data_type = "decimal(12,2)".into();
        let mut code = column("code", "varchar", ValueKind::Text);
        code.data_type = "varchar(20)".into();
        let mut phone = column("phone", "varchar", ValueKind::Text);
        phone.data_type = "Phone".into();
        let mut shelf = column("shelf", "int", ValueKind::Number);
        shelf.data_type = "Shelf".into();
        let meta = TableMeta {
            columns: vec![
                column("at", "datetime", ValueKind::Temporal),
                amount,
                code,
                phone,
                shelf,
                column("tag", "varbinary", ValueKind::Binary),
            ],
            primary_key: vec![
                "at".into(),
                "amount".into(),
                "code".into(),
                "phone".into(),
                "shelf".into(),
                "tag".into(),
            ],
            estimated_rows: None,
        };
        let key = |column: &str, value: &str| CellValue {
            column: column.into(),
            value: Some(value.into()),
        };
        let (clause, values) = key_clause(
            &meta,
            &[
                key("tag", "0x0A0B"),
                key("shelf", "7"),
                key("phone", "081"),
                key("code", "ก-1"),
                key("amount", "12.50"),
                key("at", "2026-12-10 21:15:00.000"),
            ],
        )
        .unwrap();
        assert_eq!(
            clause,
            "[at] = CONVERT(datetime, @P1, 121) AND [amount] = CONVERT(decimal(12,2), @P2) \
             AND [code] = @P3 AND [phone] = @P4 \
             AND LEFT(CONVERT(nvarchar(max), [shelf]), 1001) = @P5 \
             AND [tag] = CONVERT(varbinary(max), @P6, 2)"
        );
        assert_eq!(
            values,
            [
                "2026-12-10 21:15:00.000",
                "12.50",
                "ก-1",
                "081",
                "7",
                "0A0B"
            ]
        );
        let missing = key_clause(&meta, &[key("at", "2026-12-10")]).unwrap_err();
        assert!(
            missing.to_string().contains("no value for amount"),
            "{missing}"
        );
        let keyless = TableMeta {
            primary_key: Vec::new(),
            ..meta
        };
        assert!(matches!(
            key_clause(&keyless, &[]),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn servers_before_2012_are_told_apart() {
        assert_eq!(major("16.0.4335.5"), 16);
        assert_eq!(major("10.50.6000.34"), 10);
        assert!(major("10.50.6000.34") < MIN_MAJOR);
        assert!(major("11.0.7001.0") >= MIN_MAJOR);
        assert_eq!(major(""), 0);
    }
}
