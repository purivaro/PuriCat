//! A query tab on SQL Server ([ADR 0034](../../../../../docs/adr/0034-sql-server-query-tab.md)).
//!
//! A script runs batch by batch, each batch sent whole as SQL Server's own tools send it. What
//! the server says while it runs is kept in order: rows, the count each statement reports,
//! `PRINT` output, warnings, and every error with the line it refers to.
//!
//! The impact guard works as on the other engines, by measuring, but on what SQL Server
//! reports: a batch that only changes rows runs inside a transaction of PuriCat's own, which
//! is rolled back when the statements of the batch report more changed rows than allowed, or
//! report none at all (`SET NOCOUNT ON`), or fail. Whether a transaction is already open is
//! asked from the server (`@@TRANCOUNT`), never guessed from the text.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use tiberius::BatchItem;

use super::super::script::{self, Kind};
use super::super::sqlserver::{self, Conn};
use super::{
    preview, Console, ResultColumn, ResultSet, RunOptions, RunOutcome, StatementOutcome, Status,
};
use crate::model::Engine;
use crate::{Error, Result};

/// How often a running batch looks at the stop flag.
const TICK: Duration = Duration::from_millis(100);
/// After Stop, how long the token being read may take to arrive, so the connection is left
/// at the edge of a token rather than inside one.
const GRACE: Duration = Duration::from_millis(250);
/// How long the server has to acknowledge a cancel before the connection is given up.
const CANCEL_WAIT: Duration = Duration::from_secs(10);

/// The server's codes (`CurCmd`) for statements that change rows: `SELECT … INTO`, `INSERT`,
/// `DELETE`, `UPDATE` and `MERGE`.
const CHANGES_ROWS: &[u16] = &[194, 195, 196, 197, 279];

/// Informational messages SQL Server's own tools do not show: the database or language was
/// changed (`USE`, `SET LANGUAGE`).
const UNSHOWN: &[u32] = &[5701, 5703];

/// What the server reported for one batch.
#[derive(Default)]
struct Batch {
    sets: Vec<(ResultSet, bool)>,
    /// Rows changed by the batch's own statements, when the server counted any. Rows a
    /// trigger changes are not included, as on the other engines.
    changed: Option<u64>,
    /// A statement of the batch changed rows without reporting how many (`SET NOCOUNT ON`).
    unmeasured: bool,
    errors: Vec<String>,
    notices: Vec<String>,
    cancelled: bool,
    /// The connection failed: nothing more can run on it.
    lost: Option<String>,
}

/// The transaction state of the session, as the server knows it.
struct Session {
    /// `@@TRANCOUNT`: open transactions, nested ones included.
    open: i32,
    /// `XACT_STATE()`: 1 can be committed, -1 can only be rolled back, 0 none.
    state: i16,
    /// `SET IMPLICIT_TRANSACTIONS ON`: a statement that changes rows opens a transaction that
    /// the user ends.
    implicit: bool,
}

impl Console {
    pub(crate) fn sqlserver(conn: Conn) -> Console {
        Console {
            conn: super::Conn::SqlServer(Box::new(conn)),
            canceller: super::Canceller::SqlServer,
            in_transaction: false,
            autocommit: Some(true),
            lost: false,
            stored: Vec::new(),
        }
    }

    fn tsql_conn(&mut self) -> &mut Conn {
        match &mut self.conn {
            super::Conn::SqlServer(conn) => conn,
            _ => unreachable!("a T-SQL run is only started on a SQL Server console"),
        }
    }

    /// Run a T-SQL script batch by batch, stopping at the first batch that reports an error,
    /// is blocked by the impact guard, or is cancelled through `stop`.
    pub(super) async fn run_tsql(
        &mut self,
        sql: &str,
        options: &RunOptions,
        stop: &AtomicBool,
    ) -> Result<RunOutcome> {
        if let Some((line, text)) = script::tsql::repeated_batch(sql) {
            return Err(Error::Invalid(format!(
                "Line {line}: “{text}” would run the batch above it more than once. PuriCat runs \
                 each batch once: repeat the batch itself, or loop with WHILE."
            )));
        }
        let statements = script::split(Engine::Sqlserver, sql);
        if statements.is_empty() {
            return Err(Error::Invalid("There is no statement to run".into()));
        }
        let started = Instant::now();
        self.stored.clear();
        let total = statements.len();
        let mut outcomes = Vec::with_capacity(total);
        let mut resume = None;
        // Transactions open before the last batch that was sent.
        let mut open_before = 0;

        for statement in statements {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let began = Instant::now();
            let mut outcome = StatementOutcome {
                sql: statement.text.clone(),
                kind: statement.kind,
                status: Status::Ok,
                results: Vec::new(),
                rows_affected: None,
                message: None,
                notices: Vec::new(),
                elapsed_ms: 0,
            };

            // The server says whether a transaction is open: the guard must never touch one
            // that belongs to the user, and cutting a result off must not end one.
            let before = match session(self.tsql_conn()).await {
                Ok(now) => now,
                Err(e) => {
                    self.fail(&mut outcome, e);
                    outcomes.push(outcome);
                    break;
                }
            };
            open_before = before.open;
            let guarded = statement.kind == Kind::Dml && before.open == 0 && !before.implicit;
            if guarded {
                if let Err(e) = control(self.tsql_conn(), "BEGIN TRANSACTION").await {
                    self.fail(&mut outcome, e);
                    outcomes.push(outcome);
                    break;
                }
            }

            // Cutting a result off at the row limit cancels the whole batch: only a batch of
            // one query is cut, or the queries after it would not run, and only outside a
            // transaction, which a cancel rolls back when XACT_ABORT is on.
            let cancel_at_cap = statement.kind == Kind::Read
                && before.open == 0
                && script::tsql::queries(&statement.text) <= 1;
            let first_line = sql[..statement.start].matches('\n').count() + 1;
            let batch = run_batch(
                self.tsql_conn(),
                &statement.text,
                first_line,
                options.max_rows,
                cancel_at_cap,
                stop,
            )
            .await;
            outcome.notices = batch.notices;
            let changed = batch.changed.unwrap_or(0);
            let limited = guarded && options.change_limit.is_some();

            if let Some(why) = &batch.lost {
                self.lost = true;
                outcome.status = Status::Error;
                outcome.message = Some(format!(
                    "{why} — the connection was lost. Run again to reconnect."
                ));
            } else if !batch.errors.is_empty() {
                outcome.status = Status::Error;
                outcome.message = Some(batch.errors.join("\n"));
            } else if batch.cancelled {
                outcome.status = Status::Cancelled;
                outcome.message = Some("Cancelled".into());
            } else if limited && batch.unmeasured {
                outcome.status = Status::Blocked;
                outcome.message = Some(
                    "SET NOCOUNT ON kept the server from saying how many rows changed, so the \
                     change could not be measured and was rolled back. Run it without the limit \
                     if it is meant, or turn NOCOUNT off."
                        .into(),
                );
            } else if limited && options.change_limit.is_some_and(|limit| changed > limit) {
                outcome.status = Status::Blocked;
                outcome.rows_affected = Some(changed);
            }

            if guarded && !self.lost {
                self.finish_guard(&mut outcome).await;
            }

            if outcome.status != Status::Blocked {
                if batch.sets.is_empty() || statement.kind != Kind::Read {
                    outcome.rows_affected = batch.changed;
                }
                for (set, capped) in batch.sets {
                    outcome
                        .results
                        .push(preview(self.stored.len(), &set, capped));
                    self.stored.push(set);
                }
            }

            outcome.elapsed_ms = began.elapsed().as_millis() as u64;
            if outcome.status == Status::Blocked {
                resume = Some(sql[statement.start..].to_string());
            }
            let failed = outcome.status != Status::Ok;
            outcomes.push(outcome);
            if failed {
                break;
            }
        }

        // What is open now is what the server says is open.
        let mut in_transaction = false;
        if !self.lost {
            match session(self.tsql_conn()).await {
                Ok(now) => {
                    in_transaction = now.open > 0;
                    let stopped = outcomes
                        .last()
                        .is_some_and(|last| last.status == Status::Cancelled);
                    if stopped && open_before > 0 && now.open == 0 {
                        if let Some(last) = outcomes.last_mut() {
                            add_note(
                                last,
                                "Stopping it rolled back the open transaction (XACT_ABORT is on).",
                            );
                        }
                    }
                    if now.state == -1 {
                        if let Some(last) = outcomes.last_mut() {
                            add_note(
                                last,
                                "The open transaction can no longer be committed: run ROLLBACK.",
                            );
                        }
                    }
                }
                Err(e) => {
                    if let Some(last) = outcomes.last_mut() {
                        self.fail(last, e);
                    }
                }
            }
        }
        self.in_transaction = in_transaction;
        Ok(RunOutcome {
            skipped: total - outcomes.len(),
            resume,
            statements: outcomes,
            in_transaction,
            connection_lost: self.lost,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// End the guard's transaction: commit it when the batch went well and the transaction
    /// is still the guard's own and can be committed, roll it back otherwise.
    async fn finish_guard(&mut self, outcome: &mut StatementOutcome) {
        let now = match session(self.tsql_conn()).await {
            Ok(now) => now,
            Err(e) => return self.fail(outcome, e),
        };
        if now.open == 0 {
            // An error that ends the transaction (XACT_ABORT, a severe error) rolled it back.
            if outcome.status == Status::Ok {
                outcome.status = Status::Error;
            }
            return add_note(
                outcome,
                "The server rolled the batch back: nothing in it was kept.",
            );
        }
        let commit = outcome.status == Status::Ok && now.open == 1 && now.state == 1;
        if outcome.status == Status::Ok && !commit {
            outcome.status = Status::Error;
            outcome.message = Some(if now.state == -1 {
                "An error inside the batch left its transaction unable to commit.".into()
            } else {
                "The batch left a transaction of its own open.".into()
            });
        }
        let finish = if commit { "COMMIT" } else { "ROLLBACK" };
        match control(self.tsql_conn(), finish).await {
            Ok(()) if commit => {}
            Ok(()) => {
                if outcome.status != Status::Blocked {
                    add_note(
                        outcome,
                        "The batch was rolled back: nothing in it was kept.",
                    );
                }
            }
            Err(e) => {
                outcome.status = Status::Error;
                let why = sqlserver::error(e).to_string();
                if self.lost {
                    add_note(outcome, &format!("{finish} failed: {why}"));
                } else {
                    outcome.message = Some(format!("{finish} failed: {why}"));
                }
            }
        }
    }

    /// Record a failure of PuriCat's own statements on the outcome.
    fn fail(&mut self, outcome: &mut StatementOutcome, e: tiberius::error::Error) {
        outcome.status = Status::Error;
        if sqlserver::below_sql(&e) {
            self.lost = true;
            let why = sqlserver::error(e).to_string();
            outcome.message = Some(format!(
                "{why} — the connection was lost. Run again to reconnect."
            ));
        } else {
            outcome.message = Some(sqlserver::error(e).to_string());
        }
    }
}

fn add_note(outcome: &mut StatementOutcome, note: &str) {
    outcome.message = Some(match outcome.message.take() {
        Some(m) => format!("{m} — {note}"),
        None => note.to_string(),
    });
}

/// The session's transaction state.
async fn session(conn: &mut Conn) -> std::result::Result<Session, tiberius::error::Error> {
    let row = conn
        .simple_query("SELECT @@TRANCOUNT, XACT_STATE(), @@OPTIONS & 2")
        .await?
        .into_row()
        .await?
        .ok_or_else(|| tiberius::error::Error::Protocol("no transaction state".into()))?;
    Ok(Session {
        open: row.get::<i32, _>(0).unwrap_or(0),
        state: row.get::<i16, _>(1).unwrap_or(0),
        implicit: row.get::<i32, _>(2).unwrap_or(0) != 0,
    })
}

/// One statement of PuriCat's own, sent as a batch (never through `sp_executesql`, where a
/// transaction begun would end with the call).
async fn control(conn: &mut Conn, sql: &str) -> std::result::Result<(), tiberius::error::Error> {
    conn.simple_query(sql).await?.into_results().await?;
    Ok(())
}

/// Send one batch and collect what the server reports, in order.
async fn run_batch(
    conn: &mut Conn,
    text: &str,
    first_line: usize,
    max_rows: u32,
    cancel_at_cap: bool,
    stop: &AtomicBool,
) -> Batch {
    let mut out = Batch::default();
    // Interrupt the batch on the server once its stream is let go.
    let mut interrupt = false;
    {
        let mut stream = match conn.batch(text).await {
            Ok(stream) => stream,
            Err(e) => {
                record_failure(&mut out, e);
                return out;
            }
        };
        let mut open: Option<(ResultSet, bool)> = None;
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            if stop.load(Ordering::Relaxed) {
                out.cancelled = true;
                interrupt = true;
                break;
            }
            // The read of one item is kept across ticks and let go only after Stop and a
            // grace period: dropping it in the middle of a token would leave the connection
            // out of step with the server.
            let item = {
                let next = stream.try_next();
                tokio::pin!(next);
                let mut asked: Option<Instant> = None;
                loop {
                    tokio::select! {
                        biased;
                        item = &mut next => break Some(item),
                        _ = tick.tick() => {
                            if asked.is_none() && stop.load(Ordering::Relaxed) {
                                asked = Some(Instant::now());
                            }
                            if asked.is_some_and(|at| at.elapsed() >= GRACE) {
                                break None;
                            }
                        }
                    }
                }
            };
            let item = match item {
                None => {
                    out.cancelled = true;
                    interrupt = true;
                    break;
                }
                Some(Ok(Some(item))) => item,
                Some(Ok(None)) => break,
                Some(Err(e)) => {
                    record_failure(&mut out, e);
                    break;
                }
            };
            match item {
                BatchItem::Metadata(meta) => {
                    out.sets.extend(open.take());
                    let columns = meta
                        .columns()
                        .iter()
                        .map(|c| {
                            let type_name = sqlserver::type_name(c.column_type());
                            ResultColumn {
                                name: c.name().to_string(),
                                type_name: type_name.to_string(),
                                kind: sqlserver::value_kind(type_name),
                            }
                        })
                        .collect();
                    open = Some((
                        ResultSet {
                            columns,
                            rows: Vec::new(),
                        },
                        false,
                    ));
                }
                BatchItem::Row(row) => {
                    let Some((set, capped)) = open.as_mut() else {
                        continue;
                    };
                    if set.rows.len() < max_rows as usize {
                        set.rows
                            .push(row.cells().map(|(_, data)| cell(data)).collect());
                    } else if !*capped {
                        // Enough rows. A single query is stopped on the server; otherwise the
                        // rest is read and dropped so the batch completes.
                        *capped = true;
                        if cancel_at_cap {
                            interrupt = true;
                            break;
                        }
                    }
                }
                BatchItem::Done(done) => {
                    out.sets.extend(open.take());
                    if !done.in_procedure()
                        && !done.is_error()
                        && CHANGES_ROWS.contains(&done.command())
                    {
                        match done.rows() {
                            Some(n) => out.changed = Some(out.changed.unwrap_or(0) + n),
                            None => out.unmeasured = true,
                        }
                    }
                }
                // Errors with the line they refer to; PRINT and warnings as they were written,
                // as SQL Server's own tools show them.
                BatchItem::Message(message) => {
                    if message.is_error() {
                        out.errors.push(located(&message, first_line));
                    } else if !UNSHOWN.contains(&message.number()) {
                        out.notices.push(message.message().to_string());
                    }
                }
            }
        }
        out.sets.extend(open.take());
    }
    if interrupt && out.lost.is_none() {
        match tokio::time::timeout(CANCEL_WAIT, conn.cancel_query()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => out.lost = Some(sqlserver::error(e).to_string()),
            Err(_) => out.lost = Some("The server did not acknowledge the cancel".into()),
        }
    }
    out
}

fn record_failure(out: &mut Batch, e: tiberius::error::Error) {
    if sqlserver::below_sql(&e) {
        out.lost = Some(sqlserver::error(e).to_string());
    } else {
        out.errors.push(sqlserver::error(e).to_string());
    }
}

/// A value of a query tab's result: binaries as SQL Server's tools show them, `0x…`.
fn cell(data: &tiberius::ColumnData<'_>) -> Option<String> {
    let text = sqlserver::text_of(data)?;
    Some(match data {
        tiberius::ColumnData::Binary(_) => format!("0x{text}"),
        _ => text,
    })
}

/// A message with the line of the script it refers to: the batch's lines are counted from
/// its first, `first_line` of the script. A message from inside a procedure or trigger names
/// it, with the line in its own text.
fn located(message: &tiberius::ServerMessage, first_line: usize) -> String {
    at_line(
        message.message(),
        message.procedure(),
        message.line() as usize,
        first_line,
    )
}

fn at_line(text: &str, procedure: &str, line: usize, first_line: usize) -> String {
    match (procedure, line) {
        (_, 0) => text.to_string(),
        ("", line) => format!("Line {}: {text}", first_line + line - 1),
        (procedure, line) => format!("{procedure}, line {line}: {text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_names_the_line_of_the_script() {
        // Line 2 of a batch that starts on line 4 of the script.
        assert_eq!(at_line("Oops.", "", 2, 4), "Line 5: Oops.");
        assert_eq!(at_line("Oops.", "", 1, 1), "Line 1: Oops.");
        assert_eq!(at_line("Oops.", "p_move", 7, 4), "p_move, line 7: Oops.");
        assert_eq!(at_line("Oops.", "", 0, 4), "Oops.");
    }

    #[test]
    fn binaries_read_as_hex_with_their_prefix() {
        assert_eq!(
            cell(&tiberius::ColumnData::Binary(Some(vec![0x0A, 0xFF].into()))).as_deref(),
            Some("0x0AFF")
        );
        assert_eq!(cell(&tiberius::ColumnData::Binary(None)), None);
        assert_eq!(
            cell(&tiberius::ColumnData::I32(Some(-7))).as_deref(),
            Some("-7")
        );
    }
}
