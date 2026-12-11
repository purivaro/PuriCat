//! Added by PuriCat (see PURICAT.md): a batch's response, token by token, as an interactive
//! client shows it. [`QueryStream`](super::QueryStream) keeps rows and their metadata only;
//! this stream also yields the end of each statement, with the count of the rows it
//! affected, and the server's messages and errors, in the order the server sent them.

use crate::tds::codec::{TokenDone, TokenError, TokenInfo};
use crate::tds::stream::{ReceivedToken, ResultMetadata};
use crate::{row::ColumnType, Column, Row};
use futures_util::{
    ready,
    stream::{BoxStream, Stream, StreamExt},
};
use std::{
    pin::Pin,
    sync::Arc,
    task::{self, Poll},
};

/// The response to a SQL batch, from [`Client::batch`](crate::Client::batch).
///
/// Server errors arrive as [`BatchItem::Message`] items where the server sent them, and the
/// stream goes on with the rest of the response: an error that ends one statement does not
/// necessarily end the batch. The stream itself fails only when the connection does.
pub struct BatchStream<'a> {
    token_stream: BoxStream<'a, crate::Result<ReceivedToken>>,
    columns: Option<Arc<Vec<Column>>>,
    result_set_index: Option<usize>,
    /// Every server error was yielded as a message before the token stream repeats the
    /// first of them at its end.
    errors_seen: bool,
}

impl std::fmt::Debug for BatchStream<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BatchStream")
            .field("columns", &self.columns)
            .field("result_set_index", &self.result_set_index)
            .finish()
    }
}

/// One item of a [`BatchStream`].
#[derive(Debug)]
pub enum BatchItem {
    /// The columns of the rows that follow.
    Metadata(ResultMetadata),
    /// A single row of data.
    Row(Row),
    /// The end of one statement (a `DONE`, `DONEINPROC` or `DONEPROC` token).
    Done(StatementDone),
    /// A message from the server: `PRINT`, a warning or `RAISERROR` of severity 10 or less
    /// (an `INFO` token), or an error (an `ERROR` token).
    Message(ServerMessage),
}

/// The end of one statement of a batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatementDone {
    rows: Option<u64>,
    command: u16,
    error: bool,
    attention: bool,
    in_procedure: bool,
}

impl StatementDone {
    pub(crate) fn from_token(done: &TokenDone, in_procedure: bool) -> Self {
        Self {
            rows: done.counted_rows(),
            command: done.cur_cmd(),
            error: done.has_error(),
            attention: done.is_attention(),
            in_procedure,
        }
    }

    /// The rows the statement affected or returned. `None` when the server did not count
    /// them: the statement has no count, or `SET NOCOUNT ON` hides it.
    pub fn rows(&self) -> Option<u64> {
        self.rows
    }

    /// The server's code for the kind of statement (its `CurCmd`: 193 is `SELECT`, 195
    /// `INSERT`, 196 `DELETE`, 197 `UPDATE`, 279 `MERGE`, and so on).
    pub fn command(&self) -> u16 {
        self.command
    }

    /// The statement ended with an error.
    pub fn is_error(&self) -> bool {
        self.error
    }

    /// The server acknowledges a cancel with this token.
    pub fn is_attention(&self) -> bool {
        self.attention
    }

    /// A statement of a stored procedure or trigger ended (`DONEINPROC`), or the procedure
    /// itself did (`DONEPROC`), rather than a statement of the batch (`DONE`).
    pub fn in_procedure(&self) -> bool {
        self.in_procedure
    }
}

/// A message or an error from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerMessage {
    number: u32,
    state: u8,
    class: u8,
    message: String,
    procedure: String,
    line: u32,
    error: bool,
}

impl ServerMessage {
    fn from_info(info: TokenInfo) -> Self {
        Self {
            number: info.number,
            state: info.state,
            class: info.class,
            message: info.message,
            procedure: info.procedure,
            line: info.line,
            error: false,
        }
    }

    fn from_error(error: TokenError) -> Self {
        Self {
            number: error.code,
            state: error.state,
            class: error.class,
            message: error.message,
            procedure: error.procedure,
            line: error.line,
            error: true,
        }
    }

    /// The message's number (`0` for `PRINT`).
    pub fn number(&self) -> u32 {
        self.number
    }

    /// The state the server reported with the number.
    pub fn state(&self) -> u8 {
        self.state
    }

    /// The severity: 10 or less for information, 11 and above for an error.
    pub fn class(&self) -> u8 {
        self.class
    }

    /// The text of the message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The stored procedure, function or trigger it came from, if any.
    pub fn procedure(&self) -> &str {
        &self.procedure
    }

    /// The line of the batch (or of the procedure) it refers to.
    pub fn line(&self) -> u32 {
        self.line
    }

    /// An `ERROR` token, as opposed to an `INFO` token.
    pub fn is_error(&self) -> bool {
        self.error
    }
}

impl<'a> BatchStream<'a> {
    pub(crate) fn new(token_stream: BoxStream<'a, crate::Result<ReceivedToken>>) -> Self {
        Self {
            token_stream,
            columns: None,
            result_set_index: None,
            errors_seen: false,
        }
    }
}

impl Stream for BatchStream<'_> {
    type Item = crate::Result<BatchItem>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();

        loop {
            let token = match ready!(this.token_stream.poll_next_unpin(cx)) {
                Some(Ok(token)) => token,
                // The token stream repeats the first server error at its end; it was
                // yielded already, where the server sent it.
                Some(Err(crate::Error::Server(_))) if this.errors_seen => {
                    return Poll::Ready(None)
                }
                Some(Err(e)) => return Poll::Ready(Some(Err(e))),
                None => return Poll::Ready(None),
            };

            let item = match token {
                ReceivedToken::NewResultset(meta) => {
                    let columns = meta
                        .columns
                        .iter()
                        .map(|x| Column {
                            name: x.col_name.to_string(),
                            column_type: ColumnType::from(&x.base.ty),
                        })
                        .collect::<Vec<_>>();
                    let columns = Arc::new(columns);
                    this.columns = Some(columns.clone());
                    this.result_set_index = this.result_set_index.map(|i| i + 1);
                    BatchItem::Metadata(ResultMetadata {
                        columns,
                        result_index: *this.result_set_index.get_or_insert(0),
                    })
                }
                ReceivedToken::Row(data) => {
                    let Some(columns) = this.columns.as_ref() else {
                        return Poll::Ready(Some(Err(crate::Error::Protocol(
                            "ROW token arrived before any column metadata".into(),
                        ))));
                    };
                    BatchItem::Row(Row {
                        columns: columns.clone(),
                        data,
                        result_index: this.result_set_index.unwrap_or(0),
                    })
                }
                ReceivedToken::Done(done) => BatchItem::Done(StatementDone::from_token(&done, false)),
                ReceivedToken::DoneInProc(done) | ReceivedToken::DoneProc(done) => {
                    BatchItem::Done(StatementDone::from_token(&done, true))
                }
                ReceivedToken::Info(info) => BatchItem::Message(ServerMessage::from_info(info)),
                ReceivedToken::Error(error) => {
                    this.errors_seen = true;
                    BatchItem::Message(ServerMessage::from_error(error))
                }
                _ => continue,
            };
            return Poll::Ready(Some(Ok(item)));
        }
    }
}
