//! T-SQL scripts ([ADR 0034](../../../../../docs/adr/0034-sql-server-query-tab.md)).
//!
//! A script is a series of batches separated by `GO` lines, the way SQL Server's own tools
//! split it, and each batch is sent whole: the server parses it, and its statements need no
//! semicolons between them (`SELECT 1 DELETE FROM t` is two). So the batch is the unit here,
//! and what it does is judged from every word in it, never from its first word alone. The
//! judgement leans one way: a batch that might write is never called a read.

use super::{scan, Kind, Statement};
use crate::model::Engine;

/// Statement keywords other than `SELECT` and `WITH`. Any of them in a batch keeps it from
/// counting as a read; some are not reserved words, so a column of that name (unbracketed)
/// costs a confirmation on Production, and nothing more.
const STATEMENTS: &[&str] = &[
    "ADD",
    "ALTER",
    "BACKUP",
    "BEGIN",
    "BREAK",
    "BULK",
    "CHECKPOINT",
    "CLOSE",
    "COMMIT",
    "CONTINUE",
    "CREATE",
    "DBCC",
    "DEALLOCATE",
    "DECLARE",
    "DELETE",
    "DENY",
    "DISABLE",
    "DROP",
    "ENABLE",
    "EXEC",
    "EXECUTE",
    "GET",
    "GOTO",
    "GRANT",
    "IF",
    "INSERT",
    "KILL",
    "MERGE",
    "MOVE",
    "OPEN",
    "PRINT",
    "RAISERROR",
    "READTEXT",
    "RECEIVE",
    "RECONFIGURE",
    "RESTORE",
    "RETURN",
    "REVERT",
    "REVOKE",
    "ROLLBACK",
    "SAVE",
    "SEND",
    "SET",
    "SETUSER",
    "SHUTDOWN",
    "THROW",
    "TRUNCATE",
    "UPDATE",
    "UPDATETEXT",
    "USE",
    "WAITFOR",
    "WHILE",
    "WRITETEXT",
];

/// Words that write even inside a `SELECT`: `SELECT … INTO` makes a table, and the `OPEN…`
/// functions pass text to another server, where it may write.
const NOT_READ: &[&str] = &["INTO", "OPENQUERY", "OPENROWSET", "OPENDATASOURCE"];

const DML: &[&str] = &["INSERT", "UPDATE", "DELETE", "MERGE"];

const DDL: &[&str] = &[
    "CREATE", "ALTER", "DROP", "TRUNCATE", "GRANT", "REVOKE", "DENY", "ENABLE", "DISABLE",
];

/// Words of a batch that PuriCat must not wrap in a transaction of its own: a procedure may
/// end that transaction itself, and these statements cannot run inside one or act outside it.
const OUTSIDE: &[&str] = &[
    "EXEC",
    "EXECUTE",
    "BACKUP",
    "RESTORE",
    "DBCC",
    "KILL",
    "RECONFIGURE",
    "SHUTDOWN",
    "CHECKPOINT",
    "DATABASE",
    "FULLTEXT",
    "BULK",
];

/// Words that start a statement and so end the one before them, for finding a `WHERE`
/// (`SET` and `WITH` are handled where they are met).
const STARTS: &[&str] = &[
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "CREATE",
    "ALTER",
    "DROP",
    "TRUNCATE",
    "EXEC",
    "EXECUTE",
    "DECLARE",
    "IF",
    "WHILE",
    "BEGIN",
    "PRINT",
    "RAISERROR",
    "THROW",
    "RETURN",
    "WAITFOR",
    "USE",
    "GRANT",
    "REVOKE",
    "DENY",
    "COMMIT",
    "ROLLBACK",
    "SAVE",
    "BACKUP",
    "RESTORE",
    "DBCC",
    "KILL",
    "OPEN",
    "CLOSE",
    "FETCH",
    "DEALLOCATE",
    "GOTO",
    "BREAK",
    "CONTINUE",
    "BULK",
];

struct Word {
    text: String,
    depth: usize,
    start: usize,
    end: usize,
}

enum Token {
    Word(Word),
    /// A semicolon: the end of a statement.
    End,
}

fn tokens(sql: &str) -> Vec<Token> {
    use std::cell::RefCell;
    let out = RefCell::new(Vec::new());
    scan(
        Engine::Sqlserver,
        sql,
        |word, depth, start| {
            out.borrow_mut().push(Token::Word(Word {
                text: word.to_ascii_uppercase(),
                depth,
                start,
                end: start + word.len(),
            }))
        },
        |_| out.borrow_mut().push(Token::End),
    );
    out.into_inner()
}

/// Is `GO` at `start..end` a batch separator: alone on its line, but for a count (`GO 5`)
/// and a `--` comment? Returns the count's text when there is one.
fn go_line(sql: &str, start: usize, end: usize) -> Option<Option<&str>> {
    let line_start = sql[..start].rfind('\n').map_or(0, |n| n + 1);
    if !sql[line_start..start]
        .chars()
        .all(|c| c == ' ' || c == '\t')
    {
        return None;
    }
    let rest = &sql[end..];
    let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
    let line = line.trim_end_matches('\r');
    let line = line.find("--").map_or(line, |at| &line[..at]).trim();
    if line.is_empty() {
        Some(None)
    } else if line.bytes().all(|b| b.is_ascii_digit()) && line.len() <= 9 {
        Some(Some(line))
    } else {
        None
    }
}

/// The `GO` lines of a script that are separators: where each starts and where its line ends,
/// with its count if it has one.
fn separators(sql: &str) -> Vec<(usize, usize, Option<String>)> {
    let mut out = Vec::new();
    for token in tokens(sql) {
        let Token::Word(word) = token else { continue };
        if word.text != "GO" {
            continue;
        }
        if let Some(count) = go_line(sql, word.start, word.end) {
            let line_end = sql[word.end..]
                .find('\n')
                .map_or(sql.len(), |n| word.end + n);
            out.push((word.start, line_end, count.map(str::to_string)));
        }
    }
    out
}

/// Byte ranges of a script's batches: the text between its `GO` lines.
pub(super) fn batches(sql: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    for (start, line_end, _) in separators(sql) {
        out.push((from, start));
        from = (line_end + 1).min(sql.len());
    }
    out.push((from, sql.len()));
    out
}

/// The first `GO` line with a count (`GO 5`, which sqlcmd reads as "run the batch five
/// times"), as its line number and text. PuriCat refuses the script rather than run the
/// batch once.
pub fn repeated_batch(sql: &str) -> Option<(usize, String)> {
    let (start, line_end, _) = separators(sql)
        .into_iter()
        .find(|(_, _, count)| count.is_some())?;
    let line = sql[..start].matches('\n').count() + 1;
    Some((line, sql[start..line_end].trim().to_string()))
}

/// The batch at `from..to` as a statement of the script, unless it holds nothing but
/// whitespace and comments.
pub(super) fn statement(sql: &str, from: usize, to: usize) -> Option<Statement> {
    let piece = &sql[from..to];
    let first = tokens(piece).into_iter().find_map(|t| match t {
        Token::Word(w) => Some(w.start),
        Token::End => None,
    })?;
    let lead = piece.len() - piece.trim_start().len();
    let text = piece.trim().to_string();
    let (kind, danger) = classify(&text);
    Some(Statement {
        text,
        start: from + lead,
        body: from + first,
        kind,
        danger,
    })
}

/// A batch that defines a procedure, function, trigger or view. SQL Server takes the whole
/// batch as the definition, and the body does not run when it is made.
fn is_definition(words: &[&Word]) -> bool {
    let word = |i: usize| words.get(i).map(|w| w.text.as_str());
    let at = match (word(0), word(1), word(2)) {
        (Some("CREATE"), Some("OR"), Some("ALTER")) => 3,
        (Some("CREATE" | "ALTER"), _, _) => 1,
        _ => return false,
    };
    matches!(
        word(at),
        Some("PROC" | "PROCEDURE" | "FUNCTION" | "TRIGGER" | "VIEW")
    )
}

pub(super) fn classify(batch: &str) -> (Kind, Option<&'static str>) {
    let tokens = tokens(batch);
    let words: Vec<&Word> = tokens
        .iter()
        .filter_map(|t| match t {
            Token::Word(w) => Some(w),
            Token::End => None,
        })
        .collect();
    let Some(first) = words.first().map(|w| w.text.as_str()) else {
        return (Kind::Other, None);
    };
    if is_definition(&words) {
        return (Kind::Ddl, None);
    }
    let has = |names: &[&str]| words.iter().any(|w| names.contains(&w.text.as_str()));
    let follows = |a: &str, b: &[&str]| {
        words
            .windows(2)
            .any(|p| p[0].text == a && b.contains(&p[1].text.as_str()))
    };
    let opens_transaction = follows("BEGIN", &["TRAN", "TRANSACTION", "DISTRIBUTED"]);
    let transaction = opens_transaction || has(&["COMMIT", "ROLLBACK", "SAVE"]);
    // A batch may start by naming a procedure, without EXEC.
    let procedure = !STATEMENTS.contains(&first) && !matches!(first, "SELECT" | "WITH" | "FETCH");
    let outside = procedure || has(OUTSIDE);
    let dml = words.iter().enumerate().any(|(i, w)| {
        DML.contains(&w.text.as_str())
            // `INNER MERGE JOIN` and `OPTION (MERGE JOIN)` are join hints.
            && !(w.text == "MERGE" && words.get(i + 1).is_some_and(|n| n.text == "JOIN"))
    });
    let ddl = has(DDL);
    let reads = matches!(first, "SELECT" | "WITH")
        && !has(STATEMENTS)
        && !has(NOT_READ)
        // `NEXT VALUE FOR` advances a sequence.
        && !follows("NEXT", &["VALUE"]);
    let kind = if reads {
        Kind::Read
    } else if transaction {
        if dml || ddl || outside {
            Kind::Other
        } else {
            Kind::Transaction
        }
    } else if outside {
        Kind::Other
    } else if dml {
        Kind::Dml
    } else if ddl {
        Kind::Ddl
    } else {
        Kind::Other
    };
    (kind, danger(batch, &tokens))
}

/// Why a batch deserves a second look: the most serious thing found in it.
fn danger(sql: &str, tokens: &[Token]) -> Option<&'static str> {
    let mut drops_object = false;
    let mut drops_part = false;
    let mut truncates = false;
    let mut unbounded = false;
    // The statement keyword that the current statement started with, as far as can be told.
    let mut current: Option<&str> = None;
    for (i, token) in tokens.iter().enumerate() {
        let Token::Word(word) = token else {
            current = None;
            continue;
        };
        let text = word.text.as_str();
        match text {
            "DROP" if current == Some("ALTER") => drops_part = true,
            "DROP" => drops_object = true,
            "TRUNCATE" => truncates = true,
            "UPDATE" | "DELETE" if word.depth == 0 && changes_rows(sql, tokens, i) => {
                unbounded |= !has_where(sql, tokens, i);
            }
            _ => {}
        }
        if word.depth == 0 && (STARTS.contains(&text) || text == "SET" && current != Some("UPDATE"))
        {
            current = Some(match text {
                "ALTER" | "UPDATE" => text,
                _ => "",
            });
        }
    }
    if drops_object {
        Some("Drops an object, with everything in it")
    } else if truncates {
        Some("Removes every row of the table")
    } else if unbounded {
        Some("No WHERE clause: every row of the table is affected")
    } else if drops_part {
        Some("Drops part of an object (a column, constraint or index)")
    } else {
        None
    }
}

fn word_at(tokens: &[Token], i: usize) -> Option<&Word> {
    match tokens.get(i) {
        Some(Token::Word(w)) => Some(w),
        _ => None,
    }
}

/// Is the `UPDATE` or `DELETE` at `i` a statement that changes rows, rather than an action of
/// `MERGE` (`THEN DELETE`), a privilege (`GRANT UPDATE ON`), a foreign key's rule
/// (`ON DELETE`), `UPDATE STATISTICS` or the trigger function `UPDATE(column)`?
fn changes_rows(sql: &str, tokens: &[Token], i: usize) -> bool {
    let word = word_at(tokens, i).expect("a word");
    let before = i
        .checked_sub(1)
        .and_then(|b| word_at(tokens, b))
        .map(|w| w.text.as_str());
    let after = word_at(tokens, i + 1).map(|w| w.text.as_str());
    if matches!(
        before,
        Some("THEN" | "ON" | "FOR" | "AFTER" | "OF" | "GRANT" | "REVOKE" | "DENY")
    ) || matches!(after, Some("ON" | "STATISTICS"))
    {
        return false;
    }
    !sql[word.end..].trim_start().starts_with('(')
}

/// Does the `UPDATE` or `DELETE` at `i` have a `WHERE` of its own, before the next statement?
fn has_where(sql: &str, tokens: &[Token], i: usize) -> bool {
    let update = word_at(tokens, i).is_some_and(|w| w.text == "UPDATE");
    let mut set_seen = false;
    for token in &tokens[i + 1..] {
        let Token::Word(word) = token else {
            return false;
        };
        if word.depth > 0 {
            continue;
        }
        match word.text.as_str() {
            "WHERE" => return true,
            // The UPDATE's own SET; a second one starts a statement.
            "SET" if update && !set_seen => set_seen = true,
            "SET" => return false,
            // A table hint, `WITH (…)`; otherwise a common table expression begins.
            "WITH" if sql[word.end..].trim_start().starts_with('(') => {}
            "WITH" => return false,
            other if STARTS.contains(&other) => return false,
            _ => {}
        }
    }
    false
}

/// How many queries a reading batch holds: its `SELECT`s outside parentheses, those joined
/// by `UNION`, `EXCEPT` or `INTERSECT` counted once, or its statements between semicolons,
/// whichever is more. A query tab cuts a single query off at its row limit; a batch of
/// several is read to its end, so that the queries after a long one still run.
pub fn queries(text: &str) -> usize {
    let (mut selects, mut statements, mut words) = (0, 0, 0);
    let mut previous = String::new();
    for token in tokens(text) {
        match token {
            Token::Word(word) => {
                words += 1;
                if word.depth > 0 {
                    continue;
                }
                let joined = matches!(previous.as_str(), "UNION" | "ALL" | "EXCEPT" | "INTERSECT");
                if word.text == "SELECT" && !joined {
                    selects += 1;
                }
                previous = word.text;
            }
            Token::End => {
                if words > 0 {
                    statements += 1;
                }
                words = 0;
                previous.clear();
            }
        }
    }
    if words > 0 {
        statements += 1;
    }
    selects.max(statements)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(sql: &str) -> Vec<String> {
        super::super::split(Engine::Sqlserver, sql)
            .into_iter()
            .map(|s| s.text)
            .collect()
    }

    fn kind(sql: &str) -> Kind {
        classify(sql).0
    }

    fn danger(sql: &str) -> Option<&'static str> {
        classify(sql).1
    }

    #[test]
    fn a_script_is_split_into_batches_on_go_lines_only() {
        let sql =
            "SELECT 1; SELECT 2\nGO\n  go  -- the second\nSELECT 'GO'\n/*\nGO\n*/ SELECT 3\nGO";
        assert_eq!(
            texts(sql),
            ["SELECT 1; SELECT 2", "SELECT 'GO'\n/*\nGO\n*/ SELECT 3"]
        );
        // Not alone on its line: part of the batch (a name, here).
        assert_eq!(texts("SELECT 1 AS GO\nGO").len(), 1);
        assert_eq!(texts("SELECT 1 GO\nSELECT 2"), ["SELECT 1 GO\nSELECT 2"]);
        // Inside a string that runs over lines, or a bracketed name.
        assert_eq!(texts("SELECT 'a\nGO\nb'").len(), 1);
        assert_eq!(texts("SELECT [x\nGO\n]").len(), 1);
        // Windows line ends.
        assert_eq!(texts("SELECT 1\r\nGO\r\nSELECT 2\r\n").len(), 2);
        // A batch of comments only is not a statement.
        assert_eq!(texts("-- nothing\nGO\nSELECT 1"), ["SELECT 1"]);
        let second =
            &super::super::split(Engine::Sqlserver, "SELECT 1\nGO\n\n  -- why\n  SELECT 2")[1];
        assert_eq!(second.start, 15);
        assert_eq!(second.body, 24);
    }

    #[test]
    fn a_go_with_a_count_is_found_with_its_line() {
        assert_eq!(
            repeated_batch("SELECT 1\nGO\nINSERT t DEFAULT VALUES\nGO 5 -- five\n"),
            Some((4, "GO 5 -- five".into()))
        );
        assert_eq!(repeated_batch("SELECT 1\nGO\n"), None);
        assert_eq!(repeated_batch("SELECT 'GO 5'"), None);
    }

    #[test]
    fn a_batch_is_a_read_only_when_nothing_in_it_writes() {
        for sql in [
            "SELECT * FROM t",
            "select top (5) * from [orders] with (nolock) where [delete] = 1",
            ";WITH c AS (SELECT 1 AS a) SELECT a FROM c",
            "SELECT a FROM t ORDER BY a OFFSET 10 ROWS FETCH NEXT 10 ROWS ONLY",
            "SELECT @n = COUNT(*) FROM t",
            "SELECT CASE WHEN a = 1 THEN 'x' ELSE 'y' END FROM t",
            "SELECT 'DELETE FROM t' AS words -- UPDATE t\n/* DROP TABLE t */",
            "SELECT * FROM OPENJSON(@j)",
            "SELECT 1\nSELECT 2",
        ] {
            assert_eq!(kind(sql), Kind::Read, "{sql}");
        }
        for sql in [
            // No semicolon is needed between two statements.
            "SELECT 1 DELETE FROM t",
            "SELECT 1 UPDATE t SET a = 1 WHERE b = 2",
            "SELECT * INTO #copy FROM t",
            "SELECT * INTO copy FROM t",
            "SELECT NEXT VALUE FOR seq",
            "SELECT * FROM OPENQUERY(other, 'DELETE FROM t')",
            "SELECT * FROM a INNER MERGE JOIN b ON a.id = b.id",
            "WITH c AS (SELECT * FROM t) DELETE FROM c",
            "DECLARE @d date = GETDATE() SELECT @d",
            "sp_who",
            "EXEC sp_who",
            "SET NOCOUNT ON",
            "PRINT 'x'",
        ] {
            assert_ne!(kind(sql), Kind::Read, "{sql}");
        }
    }

    #[test]
    fn a_batch_is_classified_by_everything_in_it() {
        assert_eq!(kind("UPDATE t SET a = 1 WHERE id = 2"), Kind::Dml);
        assert_eq!(kind("INSERT t VALUES (1) SELECT @@IDENTITY"), Kind::Dml);
        assert_eq!(
            kind("MERGE t USING s ON t.id = s.id WHEN MATCHED THEN DELETE;"),
            Kind::Dml
        );
        assert_eq!(
            kind("DELETE FROM t OUTPUT deleted.* WHERE a = 1"),
            Kind::Dml
        );
        assert_eq!(kind("USE shop; UPDATE t SET a = 1 WHERE b = 2"), Kind::Dml);
        assert_eq!(
            kind("SET IDENTITY_INSERT t ON INSERT t (id) VALUES (1)"),
            Kind::Dml
        );
        assert_eq!(
            kind("CREATE TABLE #t (a int) INSERT #t VALUES (1)"),
            Kind::Dml
        );
        // The user's own transaction, a procedure, or what cannot run in a transaction.
        assert_eq!(
            kind("BEGIN TRAN UPDATE t SET a = 1 WHERE b = 2"),
            Kind::Other
        );
        assert_eq!(kind("UPDATE t SET a = 1 WHERE b = 2 EXEC p"), Kind::Other);
        assert_eq!(kind("BULK INSERT t FROM 'x.csv'"), Kind::Other);
        assert_eq!(kind("refresh_totals 5"), Kind::Other);
        assert_eq!(kind("BEGIN TRANSACTION"), Kind::Transaction);
        assert_eq!(kind("COMMIT"), Kind::Transaction);
        assert_eq!(kind("ROLLBACK TRAN"), Kind::Transaction);
        assert_eq!(kind("CREATE TABLE t (a int)"), Kind::Ddl);
        assert_eq!(kind("TRUNCATE TABLE t"), Kind::Ddl);
        assert_eq!(kind("CREATE DATABASE x"), Kind::Other);
        assert_eq!(kind("USE shop"), Kind::Other);
        // A definition: its body does not run when it is made.
        let procedure = "CREATE OR ALTER PROCEDURE p AS BEGIN DELETE FROM t; DROP TABLE u END";
        assert_eq!(classify(procedure), (Kind::Ddl, None));
        assert_eq!(
            classify("CREATE TRIGGER tr ON t AFTER INSERT, UPDATE AS UPDATE t SET a = 1"),
            (Kind::Ddl, None)
        );
        assert_eq!(classify("alter view v as select 1 as a"), (Kind::Ddl, None));
    }

    #[test]
    fn a_change_without_where_is_found_in_its_own_statement() {
        assert!(danger("DELETE FROM t").is_some());
        assert!(danger("UPDATE t SET a = 1").is_some());
        assert!(danger("DELETE FROM t WHERE id = 1").is_none());
        assert!(danger("UPDATE t SET a = 1 FROM t JOIN u ON u.id = t.id WHERE u.b = 2").is_none());
        assert!(danger("UPDATE t WITH (ROWLOCK) SET a = 1 WHERE id = 1").is_none());
        assert!(danger("DELETE FROM t WHERE id IN (SELECT id FROM u)").is_none());
        assert!(danger("UPDATE t SET a = CASE WHEN b = 1 THEN 2 ELSE 3 END WHERE c = 4").is_none());
        // A WHERE of another statement does not count: semicolons are optional.
        assert!(danger("DELETE FROM t SELECT * FROM u WHERE a = 1").is_some());
        assert!(danger("DELETE FROM t WHERE a = 1 DELETE FROM u").is_some());
        assert!(danger("UPDATE t SET a = 1; SELECT 1 WHERE 1 = 1").is_some());
        assert!(danger("UPDATE t SET a = 1 SET @x = 1 SELECT 1 WHERE 1 = 1").is_some());
        assert!(
            danger("UPDATE t SET a = 1 WITH c AS (SELECT 1 AS b WHERE 1 = 1) SELECT * FROM c")
                .is_some()
        );
        assert!(danger("IF @x = 1 UPDATE t SET a = 1 ELSE DELETE FROM t WHERE b = 2").is_some());
        // Not a statement that changes rows.
        assert!(danger("MERGE t USING s ON t.id = s.id WHEN MATCHED THEN UPDATE SET a = s.a WHEN NOT MATCHED BY SOURCE THEN DELETE;").is_none());
        assert!(danger("GRANT SELECT, UPDATE ON t TO someone").is_none());
        assert!(danger("UPDATE STATISTICS t").is_none());
        assert!(danger(
            "ALTER TABLE t ADD CONSTRAINT f FOREIGN KEY (a) REFERENCES u (a) ON DELETE CASCADE"
        )
        .is_none());
    }

    #[test]
    fn drops_and_truncates_are_flagged() {
        assert_eq!(
            danger("DROP TABLE t"),
            Some("Drops an object, with everything in it")
        );
        assert_eq!(
            danger("IF OBJECT_ID('t') IS NOT NULL DROP TABLE t"),
            Some("Drops an object, with everything in it")
        );
        assert_eq!(
            danger("TRUNCATE TABLE t"),
            Some("Removes every row of the table")
        );
        assert_eq!(
            danger("ALTER TABLE t DROP COLUMN c"),
            Some("Drops part of an object (a column, constraint or index)")
        );
        // The most serious one is named.
        assert_eq!(
            danger("ALTER TABLE t DROP COLUMN c; DROP TABLE u"),
            Some("Drops an object, with everything in it")
        );
        assert_eq!(danger("SELECT 'DROP TABLE t'"), None);
        assert_eq!(danger("SELECT [drop] FROM t"), None);
    }

    #[test]
    fn names_variables_and_temporary_tables_are_not_keywords() {
        assert_eq!(kind("SELECT [update], [a]]b] FROM t"), Kind::Read);
        assert_eq!(kind("SELECT @delete, @@ROWCOUNT FROM #update"), Kind::Read);
        assert_eq!(kind("SELECT \"delete\" FROM t"), Kind::Read);
        assert_eq!(
            kind("SELECT N'it''s' FROM t /* nested /* DELETE */ still */"),
            Kind::Read
        );
        // A backslash escapes nothing in T-SQL.
        assert_eq!(kind("SELECT 'a\\' DELETE FROM t"), Kind::Dml);
    }

    #[test]
    fn a_parameter_is_written_as_a_unicode_literal() {
        let values = std::collections::HashMap::from([(
            "name".to_string(),
            super::super::ParamValue::Text("ภาษาไทย 'x'".into()),
        )]);
        assert_eq!(
            super::super::bind(
                Engine::Sqlserver,
                "SELECT * FROM t WHERE n = :name AND s = SCHEMA::x",
                &values
            )
            .unwrap(),
            "SELECT * FROM t WHERE n = N'ภาษาไทย ''x''' AND s = SCHEMA::x"
        );
    }
    #[test]
    fn counts_the_queries_of_a_reading_batch() {
        assert_eq!(queries("SELECT * FROM t"), 1);
        assert_eq!(queries("SELECT a FROM t UNION ALL SELECT a FROM u"), 1);
        assert_eq!(queries("SELECT a FROM t EXCEPT SELECT a FROM u;"), 1);
        assert_eq!(
            queries("WITH x AS (SELECT 1 AS a), y AS (SELECT 2 AS a) SELECT * FROM x"),
            1
        );
        assert_eq!(queries("SELECT (SELECT MAX(a) FROM u) FROM t"), 1);
        assert_eq!(queries("SELECT 1 SELECT 2"), 2);
        assert_eq!(queries("SELECT 1; SELECT 2"), 2);
        assert_eq!(queries("(SELECT 1) UNION (SELECT 2)"), 1);
        assert_eq!(queries("(SELECT 1); (SELECT 2)"), 2);
        assert_eq!(queries("SELECT ';' -- SELECT\n"), 1);
    }
}
