//! Structure compare, second part: the script that would make one side like the other
//! ([ADR 0030](../../../../docs/adr/0030-structure-compare.md), decisions 5–9). Pure: built
//! from the two sides' catalogue reads, it runs nothing. The window opens it in a query tab
//! of the target, where the person reads it and runs it with the console's own checks.
//!
//! What it writes, in this order:
//! 1. foreign keys the target has under a name the source uses for another one, dropped;
//! 2. tables only the source has, created (columns, primary key, indexes);
//! 3. for each table both have: columns added and changed, indexes added (one the target has
//!    under the same name, defined otherwise, replaced), a primary key where the target has
//!    none;
//! 4. foreign keys added, after every table and column they need;
//! 5. what it does not do, as comments: what only the target has (tables, columns, indexes,
//!    foreign keys, with the statement that would drop each, commented out), views, and every
//!    difference it cannot write without guessing, with the reason.
//!
//! Rules: every name is qualified with the target's database (MySQL) or schema (PostgreSQL);
//! no table or column is dropped; the types, defaults and expressions are the servers' own
//! text, never the table form's list; text that goes into a comment has its line breaks
//! replaced, so no name can end a comment and start a statement.

use super::compare::{compare, ColumnShape, IndexShape, KeyShape, OneSide, Shape, TableShape};
use super::{ident, table_design};
use crate::error::{Error, Result};
use crate::model::Engine;
use serde::Serialize;

/// One side of the script: what was read, and where it is.
pub struct Side<'a> {
    pub shape: &'a Shape,
    pub database: &'a str,
    /// PostgreSQL: the schema.
    pub schema: Option<&'a str>,
    /// How the script's header names it.
    pub label: &'a str,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Script {
    pub sql: String,
    /// The statements that would run.
    pub statements: usize,
    /// The differences left as comments.
    pub notes: usize,
}

/// A group of statements with the lines that say what they do.
struct Part {
    about: Vec<String>,
    sql: Vec<String>,
}

const ACTIONS: &[&str] = &[
    "NO ACTION",
    "RESTRICT",
    "CASCADE",
    "SET NULL",
    "SET DEFAULT",
];

/// The script that makes `target` like `source`. An error only when the target's own database
/// or schema cannot be named.
pub fn script(engine: Engine, source: &Side, target: &Side) -> Result<Script> {
    if !matches!(engine, Engine::Mysql | Engine::Postgres) {
        return Err(Error::Unsupported(
            "Structure compare is for MySQL and PostgreSQL".into(),
        ));
    }
    let g = Gen::new(engine, source, target)?;
    Ok(g.run())
}

struct Gen<'a> {
    engine: Engine,
    source: &'a Side<'a>,
    target: &'a Side<'a>,
    /// The target's database or schema, quoted.
    place: String,
    /// The source's schema (PostgreSQL), to find text that names it.
    source_schema: Option<&'a str>,
    first: Vec<Part>,
    created: Vec<Part>,
    changed: Vec<Part>,
    keys: Vec<Part>,
    /// Not done: one entry per difference, each with its lines (comments only).
    notes: Vec<Vec<String>>,
}

impl<'a> Gen<'a> {
    fn new(engine: Engine, source: &'a Side<'a>, target: &'a Side<'a>) -> Result<Self> {
        let place = match engine {
            Engine::Mysql => ident::mysql(target.database)?,
            _ => ident::postgres(target.schema.unwrap_or_default())?,
        };
        let source_schema = match (engine, source.schema, target.schema) {
            // The same schema name on both sides: text that names it is right on the target too.
            (Engine::Postgres, Some(s), Some(t)) if s != t => Some(s),
            _ => None,
        };
        Ok(Gen {
            engine,
            source,
            target,
            place,
            source_schema,
            first: Vec::new(),
            created: Vec::new(),
            changed: Vec::new(),
            keys: Vec::new(),
            notes: Vec::new(),
        })
    }

    fn mysql(&self) -> bool {
        self.engine == Engine::Mysql
    }

    fn quote(&self, name: &str) -> std::result::Result<String, String> {
        match self.engine {
            Engine::Mysql => ident::mysql(name),
            _ => ident::postgres(name),
        }
        .map_err(|e| format!("its name cannot be written ({e})"))
    }

    fn table(&self, name: &str) -> std::result::Result<String, String> {
        Ok(format!("{}.{}", self.place, self.quote(name)?))
    }

    fn note(&mut self, lines: Vec<String>) {
        self.notes.push(lines);
    }

    fn run(mut self) -> Script {
        let c = compare(self.source.shape, self.target.shape);
        for name in &c.only_a {
            let t = find(self.source.shape, name);
            self.create(t);
        }
        for changes in &c.changed {
            let s = find(self.source.shape, &changes.name);
            let t = find(self.target.shape, &changes.name);
            self.change(
                s,
                t,
                &changes.columns,
                &changes.indexes,
                &changes.foreign_keys,
            );
        }
        for name in &c.only_b {
            let drop = self
                .table(name)
                .map(|q| format!("DROP TABLE {q};"))
                .unwrap_or_default();
            self.note(vec![
                format!("Table {name}: only the target has it. Dropping it deletes its rows:"),
                drop,
            ]);
        }
        for v in &c.views_only_a {
            self.note(vec![format!(
                "View {v}: only the source has it. Views are not written here (their definitions are not compared)."
            )]);
        }
        for v in &c.views_only_b {
            self.note(vec![format!("View {v}: only the target has it.")]);
        }
        self.render()
    }

    // ---- columns ------------------------------------------------------------------------

    /// The text after a column's name, and what must run before and after the statement that
    /// holds it (PostgreSQL: a sequence; a comment). `table` is the target table, quoted.
    fn column(
        &self,
        c: &ColumnShape,
        table: &str,
        new_table: bool,
    ) -> std::result::Result<(String, Vec<String>, Vec<String>), String> {
        if self.mysql() {
            if c.generated {
                return Err("a generated column: its expression is not read".into());
            }
            let def = table_design::ColumnDefinition {
                name: c.name.clone(),
                column_type: c.column_type.clone(),
                nullable: c.nullable,
                default: c.default.clone(),
                default_expression: c.default_expression,
                extra: c.extra.clone(),
                comment: c.comment.clone(),
                charset: c.charset.clone(),
                collation: c.collation.clone(),
                generated: c.generated,
            };
            return table_design::mysql_column(&def)
                .map(|sql| (sql, Vec::new(), Vec::new()))
                .map_err(|e| e.to_string());
        }
        let column = self.quote(&c.name)?;
        let ty = self.server_text("type", &c.column_type)?;
        let mut sql = ty.to_string();
        let mut before = Vec::new();
        let mut after = Vec::new();
        match c.extra.as_str() {
            "identity always" => sql.push_str(" GENERATED ALWAYS AS IDENTITY"),
            "identity by default" => sql.push_str(" GENERATED BY DEFAULT AS IDENTITY"),
            "generated" => {
                let expression = c
                    .default
                    .as_deref()
                    .ok_or("a generated column whose expression was not read")?;
                let expression = self.server_text("expression", expression)?;
                sql.push_str(&format!(" GENERATED ALWAYS AS ({expression}) STORED"));
            }
            "" => {
                if let Some(d) = &c.default {
                    match self.sequence(c) {
                        Some(Ok(seq)) => {
                            if !new_table {
                                // An existing table's rows would collide with a sequence from 1.
                                return Err(format!(
                                    "its default takes numbers from a sequence ({d}); make the sequence and set it past the highest value by hand"
                                ));
                            }
                            before.push(format!("CREATE SEQUENCE IF NOT EXISTS {seq}"));
                            sql.push_str(&format!(
                                " DEFAULT nextval({}::regclass)",
                                pg_literal(&seq)
                            ));
                            after.push(format!("ALTER SEQUENCE {seq} OWNED BY {table}.{column}"));
                        }
                        Some(Err(why)) => return Err(why),
                        None => {
                            let d = self.server_text("default", d)?;
                            sql.push_str(&format!(" DEFAULT {d}"));
                        }
                    }
                }
            }
            other => return Err(format!("“{other}”, which is not written here")),
        }
        if !c.nullable {
            sql.push_str(" NOT NULL");
        }
        if let Some(comment) = c.comment.as_deref().filter(|c| !c.is_empty()) {
            after.push(format!(
                "COMMENT ON COLUMN {table}.{column} IS {}",
                pg_literal(comment)
            ));
        }
        Ok((sql, before, after))
    }

    /// PostgreSQL: the target's sequence of the same name as the one the column's default takes
    /// numbers from, quoted; an error when that is a sequence of another schema. `None`: the
    /// default takes nothing from a sequence.
    fn sequence(&self, c: &ColumnShape) -> Option<std::result::Result<String, String>> {
        let (schema, name) = c.sequence.as_ref()?;
        if Some(schema.as_str()) != self.source.schema {
            return Some(Err(format!(
                "its default takes numbers from a sequence of another schema ({schema}.{name})"
            )));
        }
        Some(
            ident::postgres(name)
                .map(|n| format!("{}.{n}", self.place))
                .map_err(|e| e.to_string()),
        )
    }

    /// Text the server wrote (a type, a default, an expression), used as it is — unless it
    /// names the source's schema, which is another place on the target.
    fn server_text<'t>(&self, what: &str, text: &'t str) -> std::result::Result<&'t str, String> {
        if text.trim().is_empty() || text.contains('\0') {
            return Err(format!("its {what} was not read"));
        }
        if let Some(schema) = self.source_schema {
            if names_schema(text, schema) {
                return Err(format!(
                    "its {what} names the source's schema ({text}); write it for the target by hand"
                ));
            }
        }
        Ok(text)
    }

    // ---- a table only the source has ---------------------------------------------------

    fn create(&mut self, t: &TableShape) {
        let table = match self.table(&t.name) {
            Ok(q) => q,
            Err(why) => {
                self.note(vec![format!("Table {}: not created: {why}.", t.name)]);
                return;
            }
        };
        let mut lines = Vec::new();
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut problems = Vec::new();
        for c in &t.columns {
            match (self.quote(&c.name), self.column(c, &table, true)) {
                (Ok(q), Ok((sql, b, a))) => {
                    lines.push(format!("{q} {sql}"));
                    before.extend(b);
                    after.extend(a);
                }
                (Err(why), _) | (_, Err(why)) => problems.push(format!("column {}: {why}", c.name)),
            }
        }
        if !problems.is_empty() {
            let mut note = vec![format!(
                "Table {}: only the source has it, and it is not created here:",
                t.name
            )];
            note.extend(problems.into_iter().map(|p| format!("  {p}")));
            self.note(note);
            return;
        }
        let mut about = vec![format!("Table {}: only the source has it", t.name)];
        let mut statements = Vec::new();
        for i in &t.indexes {
            if i.primary {
                match self.key_columns(i) {
                    Ok(cols) => lines.push(format!("PRIMARY KEY ({cols})")),
                    Err(why) => {
                        // Without its primary key the table would not be like the source.
                        self.note(vec![format!(
                            "Table {}: not created: its primary key {why}.",
                            t.name
                        )]);
                        return;
                    }
                }
            } else if self.mysql() {
                match self.mysql_index(i) {
                    Ok(clause) => lines.push(clause.replacen("INDEX", "KEY", 1)),
                    Err(why) => self.note(vec![format!(
                        "Table {}: index {} not made: {why}.",
                        t.name, i.name
                    )]),
                }
            } else {
                match self.pg_index(i, &table) {
                    Ok(sql) => statements.push(sql),
                    Err(why) => self.note(vec![format!(
                        "Table {}: index {} not made: {why}.",
                        t.name, i.name
                    )]),
                }
            }
        }
        if self.mysql() {
            about.push(
                "  its engine, character set and comment are the target's defaults; each text column keeps its own".into(),
            );
        }
        let mut sql = before;
        sql.push(format!(
            "CREATE TABLE {table} (\n  {}\n)",
            lines.join(",\n  ")
        ));
        sql.extend(statements);
        sql.extend(after);
        self.created.push(Part { about, sql });
        for k in &t.foreign_keys {
            self.add_key(&t.name, &table, k);
        }
    }

    // ---- a table both have ------------------------------------------------------------

    fn change(
        &mut self,
        s: &TableShape,
        t: &TableShape,
        columns: &[super::compare::ColumnChange],
        indexes: &[OneSide<IndexShape>],
        keys: &[OneSide<KeyShape>],
    ) {
        let table = match self.table(&s.name) {
            Ok(q) => q,
            Err(why) => {
                self.note(vec![format!("Table {}: not changed: {why}.", s.name)]);
                return;
            }
        };
        let mut about = vec![format!("Table {}", s.name)];
        let mut clauses = Vec::new(); // MySQL: one ALTER TABLE
        let mut statements = Vec::new(); // PostgreSQL
        let mut before = Vec::new();
        let mut after = Vec::new();

        for change in columns {
            match (&change.a, &change.b) {
                (Some(a), None) => match (self.quote(&a.name), self.column(a, &table, false)) {
                    (Ok(q), Ok((sql, b, af))) => {
                        about.push(format!("  add column {}", a.name));
                        if self.mysql() {
                            clauses.push(format!("ADD COLUMN {q} {sql}"));
                        } else {
                            before.extend(b);
                            statements.push(format!("ALTER TABLE {table} ADD COLUMN {q} {sql}"));
                            after.extend(af);
                        }
                    }
                    (Err(why), _) | (_, Err(why)) => self.note(vec![format!(
                        "Table {}: column {} not added: {why}.",
                        s.name, a.name
                    )]),
                },
                (None, Some(b)) => {
                    let drop = self
                        .quote(&b.name)
                        .map(|q| format!("ALTER TABLE {table} DROP COLUMN {q};"));
                    self.note(vec![
                        format!(
                            "Table {}: column {}: only the target has it. Dropping it deletes its data:",
                            s.name, b.name
                        ),
                        drop.unwrap_or_default(),
                    ]);
                }
                (Some(a), Some(b)) => {
                    let what = describe(change.fields.as_slice(), a, b);
                    match self.change_column(a, b, &change.fields, &table) {
                        Ok((c, st)) => {
                            about.push(format!("  change {}: {what}", a.name));
                            clauses.extend(c);
                            statements.extend(st);
                        }
                        Err(why) => self.note(vec![format!(
                            "Table {}: column {} ({what}) not changed: {why}.",
                            s.name, a.name
                        )]),
                    }
                }
                (None, None) => {}
            }
        }

        // Indexes: one the target has under the same name is replaced.
        let only_source: Vec<&IndexShape> = indexes.iter().filter_map(|i| i.a.as_ref()).collect();
        let mut only_target: Vec<&IndexShape> =
            indexes.iter().filter_map(|i| i.b.as_ref()).collect();
        for i in only_source {
            if i.primary {
                let target_primary = t.indexes.iter().find(|x| x.primary);
                match (target_primary, self.key_columns(i)) {
                    (None, Ok(cols)) => {
                        about.push(format!("  add the primary key ({cols})"));
                        if self.mysql() {
                            clauses.push(format!("ADD PRIMARY KEY ({cols})"));
                        } else {
                            statements
                                .push(format!("ALTER TABLE {table} ADD PRIMARY KEY ({cols})"));
                        }
                    }
                    (Some(p), _) => {
                        // Said here, not again as the target's own.
                        only_target.retain(|x| !x.primary);
                        self.note(vec![format!(
                            "Table {}: the primary keys differ (source: {}; target: {}); change it by hand.",
                            s.name,
                            i.columns.join(", "),
                            p.columns.join(", ")
                        )]);
                    }
                    (None, Err(why)) => self.note(vec![format!(
                        "Table {}: primary key not added: it {why}.",
                        s.name
                    )]),
                }
                continue;
            }
            let same_name = only_target
                .iter()
                .position(|x| !x.primary && self.same_name(&x.name, &i.name));
            let made = if self.mysql() {
                self.mysql_index(i).map(|c| vec![format!("ADD {c}")])
            } else {
                self.pg_index(i, &table).map(|s| vec![s])
            };
            match made {
                Ok(add) => {
                    if let Some(at) = same_name {
                        let old = only_target.remove(at);
                        let unique = |x: &IndexShape| if x.unique { ", unique" } else { "" };
                        about.push(format!(
                            "  replace index {}: the target's ({}{}) by the source's ({}{})",
                            i.name,
                            old.columns.join(", "),
                            unique(old),
                            i.columns.join(", "),
                            unique(i)
                        ));
                        match self.drop_index(&old.name) {
                            Ok(drop) if self.mysql() => clauses.push(drop),
                            Ok(drop) => statements.push(drop),
                            Err(why) => {
                                self.note(vec![format!(
                                    "Table {}: index {} not replaced: {why}.",
                                    s.name, i.name
                                )]);
                                continue;
                            }
                        }
                    } else {
                        about.push(format!("  add index {} ({})", i.name, i.columns.join(", ")));
                    }
                    if self.mysql() {
                        clauses.extend(add);
                    } else {
                        statements.extend(add);
                    }
                }
                Err(why) => self.note(vec![format!(
                    "Table {}: index {} not made: {why}.",
                    s.name, i.name
                )]),
            }
        }
        for i in only_target {
            let drop = if i.primary {
                String::new()
            } else {
                self.drop_index(&i.name)
                    .map(|d| {
                        if self.mysql() {
                            format!("ALTER TABLE {table} {d};")
                        } else {
                            format!("{d};")
                        }
                    })
                    .unwrap_or_default()
            };
            self.note(vec![
                format!(
                    "Table {}: {} ({}): only the target has it.",
                    s.name,
                    if i.primary {
                        "the primary key".to_string()
                    } else {
                        format!("index {}", i.name)
                    },
                    i.columns.join(", ")
                ),
                drop,
            ]);
        }

        // Foreign keys: one the target has under the same name is dropped first, and added
        // again with the other tables' keys.
        let only_source: Vec<&KeyShape> = keys.iter().filter_map(|k| k.a.as_ref()).collect();
        let mut only_target: Vec<&KeyShape> = keys.iter().filter_map(|k| k.b.as_ref()).collect();
        for k in only_source {
            if let Some(at) = only_target
                .iter()
                .position(|x| self.same_name(&x.name, &k.name))
            {
                let old = only_target.remove(at);
                match self.quote(&old.name) {
                    Ok(q) => self.first.push(Part {
                        about: vec![format!(
                            "Table {}: foreign key {} is defined otherwise on the target; it is added again below",
                            s.name, old.name
                        )],
                        sql: vec![match self.engine {
                            Engine::Mysql => format!("ALTER TABLE {table} DROP FOREIGN KEY {q}"),
                            _ => format!("ALTER TABLE {table} DROP CONSTRAINT {q}"),
                        }],
                    }),
                    Err(why) => {
                        self.note(vec![format!(
                            "Table {}: foreign key {} not replaced: {why}.",
                            s.name, k.name
                        )]);
                        continue;
                    }
                }
            }
            self.add_key(&s.name, &table, k);
        }
        for k in only_target {
            let drop = self
                .quote(&k.name)
                .map(|q| match self.engine {
                    Engine::Mysql => format!("ALTER TABLE {table} DROP FOREIGN KEY {q};"),
                    _ => format!("ALTER TABLE {table} DROP CONSTRAINT {q};"),
                })
                .unwrap_or_default();
            self.note(vec![
                format!(
                    "Table {}: foreign key {} ({}) → {}: only the target has it.",
                    s.name,
                    k.name,
                    k.columns.join(", "),
                    k.references
                ),
                drop,
            ]);
        }

        let mut sql = before;
        if self.mysql() {
            if !clauses.is_empty() {
                sql.push(format!("ALTER TABLE {table}\n  {}", clauses.join(",\n  ")));
            }
        } else {
            sql.extend(statements);
        }
        sql.extend(after);
        if !sql.is_empty() {
            self.changed.push(Part { about, sql });
        }
    }

    /// A column both have, changed to the source's: MySQL clauses or PostgreSQL statements.
    fn change_column(
        &self,
        a: &ColumnShape,
        b: &ColumnShape,
        fields: &[&str],
        table: &str,
    ) -> std::result::Result<(Vec<String>, Vec<String>), String> {
        let column = self.quote(&a.name)?;
        if self.mysql() {
            let (sql, _, _) = self.column(a, table, false)?;
            return Ok((vec![format!("MODIFY COLUMN {column} {sql}")], Vec::new()));
        }
        if fields.contains(&"extra") || !a.extra.is_empty() {
            return Err(format!(
                "an identity or generated column ({} on the source, {} on the target) is changed by hand",
                if a.extra.is_empty() { "neither" } else { &a.extra },
                if b.extra.is_empty() { "neither" } else { &b.extra }
            ));
        }
        let at = |s: &str| format!("ALTER TABLE {table} ALTER COLUMN {column} {s}");
        let mut out = Vec::new();
        let type_changes = fields.contains(&"type");
        // PostgreSQL will not convert a default to another type: it goes first.
        let default_dropped = type_changes && b.default.is_some();
        let new_default = |g: &Gen| -> std::result::Result<Option<String>, String> {
            match &a.default {
                None => Ok(None),
                Some(d) => match g.sequence(a) {
                    Some(_) => Err(format!(
                        "its default takes numbers from a sequence ({d}); make the sequence and set it past the highest value by hand"
                    )),
                    None => Ok(Some(g.server_text("default", d)?.to_string())),
                },
            }
        };
        // Checked before anything is written.
        let default = if fields.contains(&"default") || default_dropped {
            Some(new_default(self)?)
        } else {
            None
        };
        if type_changes {
            let ty = self.server_text("type", &a.column_type)?;
            if default_dropped {
                out.push(at("DROP DEFAULT"));
            }
            out.push(at(&format!("TYPE {ty} USING {column}::{ty}")));
        }
        if fields.contains(&"nullable") {
            out.push(at(if a.nullable {
                "DROP NOT NULL"
            } else {
                "SET NOT NULL"
            }));
        }
        match default {
            Some(Some(d)) => out.push(at(&format!("SET DEFAULT {d}"))),
            Some(None) if !default_dropped => out.push(at("DROP DEFAULT")),
            _ => {}
        }
        if fields.contains(&"comment") {
            out.push(format!(
                "COMMENT ON COLUMN {table}.{column} IS {}",
                match a.comment.as_deref().filter(|c| !c.is_empty()) {
                    Some(c) => pg_literal(c),
                    None => "NULL".into(),
                }
            ));
        }
        Ok((Vec::new(), out))
    }

    // ---- indexes and keys ---------------------------------------------------------------

    fn same_name(&self, x: &str, y: &str) -> bool {
        if self.mysql() {
            x.eq_ignore_ascii_case(y)
        } else {
            x == y
        }
    }

    /// The columns of a primary key, for `PRIMARY KEY (…)`.
    fn key_columns(&self, i: &IndexShape) -> std::result::Result<String, String> {
        let mut out = Vec::new();
        for c in &i.columns {
            if self.mysql() {
                if c == "(expression)" {
                    return Err("holds an expression".into());
                }
                out.push(self.quote(c)?);
            } else if pg_identifier(c) {
                // As the server wrote it, quoted where it must be.
                out.push(c.clone());
            } else {
                return Err(format!("holds {c}, which is not a plain column"));
            }
        }
        if out.is_empty() {
            return Err("has no columns that were read".into());
        }
        Ok(out.join(", "))
    }

    /// MySQL: `[UNIQUE |FULLTEXT |SPATIAL ]INDEX name (parts)`.
    fn mysql_index(&self, i: &IndexShape) -> std::result::Result<String, String> {
        let kind = match (i.method.to_ascii_uppercase().as_str(), i.unique) {
            ("FULLTEXT", _) => "FULLTEXT ",
            ("SPATIAL", _) => "SPATIAL ",
            ("BTREE" | "", true) => "UNIQUE ",
            ("BTREE" | "", false) => "",
            (other, _) => return Err(format!("a {other} index, which is not written here")),
        };
        let mut parts = Vec::new();
        for (n, c) in i.columns.iter().enumerate() {
            if c == "(expression)" {
                return Err("it holds an expression, which is not read".into());
            }
            let mut part = self.quote(c)?;
            if let Some(Some(len)) = i.lengths.get(n) {
                part.push_str(&format!("({len})"));
            }
            if i.descending.get(n) == Some(&true) {
                part.push_str(" DESC");
            }
            parts.push(part);
        }
        Ok(format!(
            "{kind}INDEX {} ({})",
            self.quote(&i.name)?,
            parts.join(", ")
        ))
    }

    /// PostgreSQL: the server's own `CREATE INDEX`, on the target's table.
    fn pg_index(&self, i: &IndexShape, table: &str) -> std::result::Result<String, String> {
        let definition = i
            .definition
            .as_deref()
            .ok_or("its definition was not read")?;
        let tail = pg_index_tail(definition).ok_or("its definition was not understood")?;
        if tail.to_ascii_uppercase().contains(" TABLESPACE ") {
            return Err("it is in a tablespace of its own".into());
        }
        let tail = self.server_text("definition", tail)?;
        Ok(format!(
            "CREATE {}INDEX {} ON {table} {tail}",
            if i.unique { "UNIQUE " } else { "" },
            self.quote(&i.name)?
        ))
    }

    fn drop_index(&self, name: &str) -> std::result::Result<String, String> {
        let q = self.quote(name)?;
        Ok(match self.engine {
            Engine::Mysql => format!("DROP INDEX {q}"),
            // An index lives in the table's schema.
            _ => format!("DROP INDEX {}.{q}", self.place),
        })
    }

    fn add_key(&mut self, table_name: &str, table: &str, k: &KeyShape) {
        match self.key_clause(k) {
            Ok(clause) => {
                let about = format!(
                    "Table {table_name}: add foreign key {} ({}) → {}",
                    k.name,
                    k.columns.join(", "),
                    k.references
                );
                let statement = format!("ALTER TABLE {table} {clause}");
                // MySQL: the table's keys in one statement.
                if self.mysql() {
                    if let Some(p) = self.keys.iter_mut().find(|p| {
                        p.sql.len() == 1 && p.sql[0].starts_with(&format!("ALTER TABLE {table}\n"))
                    }) {
                        p.about.push(about);
                        p.sql[0].push_str(&format!(",\n  {clause}"));
                        return;
                    }
                    self.keys.push(Part {
                        about: vec![about],
                        sql: vec![format!("ALTER TABLE {table}\n  {clause}")],
                    });
                } else {
                    self.keys.push(Part {
                        about: vec![about],
                        sql: vec![statement],
                    });
                }
            }
            Err(why) => self.note(vec![format!(
                "Table {table_name}: foreign key {} not added: {why}.",
                k.name
            )]),
        }
    }

    fn key_clause(&self, k: &KeyShape) -> std::result::Result<String, String> {
        if k.columns.is_empty() || k.columns.len() != k.ref_columns.len() {
            return Err("its columns were not read".into());
        }
        // The referenced table is another schema's when it is not one of the source's.
        let local = self
            .source
            .shape
            .tables
            .iter()
            .any(|t| t.name == k.references);
        if !local {
            return Err(format!(
                "it refers to {}, outside the compared {}",
                k.references,
                if self.mysql() { "database" } else { "schema" }
            ));
        }
        let mut actions = Vec::new();
        for (what, action) in [("DELETE", &k.on_delete), ("UPDATE", &k.on_update)] {
            let a = action.trim().to_ascii_uppercase();
            if !ACTIONS.contains(&a.as_str()) {
                return Err(format!("its ON {what} ({action}) is not written here"));
            }
            actions.push(format!("ON {what} {a}"));
        }
        let list = |cols: &[String]| -> std::result::Result<String, String> {
            Ok(cols
                .iter()
                .map(|c| self.quote(c))
                .collect::<std::result::Result<Vec<_>, _>>()?
                .join(", "))
        };
        Ok(format!(
            "ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({}) {}",
            self.quote(&k.name)?,
            list(&k.columns)?,
            self.table(&k.references)?,
            list(&k.ref_columns)?,
            actions.join(" ")
        ))
    }

    // ---- the text -----------------------------------------------------------------------

    fn render(self) -> Script {
        let mut out = String::new();
        let mut statements = 0;
        let line = |out: &mut String, text: &str| {
            out.push_str("-- ");
            out.push_str(&comment_text(text));
            out.push('\n');
        };
        line(
            &mut out,
            "PuriCat structure compare: a script to make the target like the source.",
        );
        line(&mut out, &format!("Target: {}", self.target.label));
        line(&mut out, &format!("Source: {}", self.source.label));
        line(
            &mut out,
            "Nothing has run. Read every statement before you run it.",
        );
        line(
            &mut out,
            "It adds and changes; it drops no table and no column. What only the target has is listed at the end, commented out.",
        );
        line(
            &mut out,
            if self.mysql() {
                "MySQL commits each statement as it runs: if one fails, the script stops there and the ones before it stay done."
            } else {
                "Each statement takes effect as it runs: if one fails, the script stops there and the ones before it stay done."
            },
        );
        let sections: [(&str, &Vec<Part>); 4] = [
            (
                "Foreign keys the target defines otherwise, dropped first",
                &self.first,
            ),
            ("Tables only the source has", &self.created),
            ("Tables both have", &self.changed),
            (
                "Foreign keys, after the tables and columns they need",
                &self.keys,
            ),
        ];
        for (title, parts) in sections {
            if parts.is_empty() {
                continue;
            }
            out.push('\n');
            line(&mut out, &format!("== {title}"));
            for p in parts {
                out.push('\n');
                for a in &p.about {
                    line(&mut out, a);
                }
                for s in &p.sql {
                    out.push_str(s);
                    out.push_str(";\n");
                    statements += 1;
                }
            }
        }
        if statements == 0 {
            out.push('\n');
            line(
                &mut out,
                "Nothing to run: the target has everything the source has that is written here.",
            );
        }
        if !self.notes.is_empty() {
            out.push('\n');
            line(&mut out, "== Not done here: read, then decide");
            for n in &self.notes {
                out.push('\n');
                for l in n.iter().filter(|l| !l.is_empty()) {
                    line(&mut out, l);
                }
            }
        }
        Script {
            sql: out,
            statements,
            notes: self.notes.len(),
        }
    }
}

fn find<'s>(shape: &'s Shape, name: &str) -> &'s TableShape {
    shape
        .tables
        .iter()
        .find(|t| t.name == name)
        .expect("a compared table is on its side")
}

/// What differs in a column, for the comment above its change.
fn describe(fields: &[&str], a: &ColumnShape, b: &ColumnShape) -> String {
    let shown = |v: &Option<String>| v.clone().unwrap_or_else(|| "none".into());
    fields
        .iter()
        .map(|f| match *f {
            "type" => format!("type {} → {}", b.column_type, a.column_type),
            "nullable" => format!(
                "{} → {}",
                if b.nullable { "NULL" } else { "NOT NULL" },
                if a.nullable { "NULL" } else { "NOT NULL" }
            ),
            "default" => format!("default {} → {}", shown(&b.default), shown(&a.default)),
            "extra" => format!("extras {} → {}", b.extra, a.extra),
            "comment" => "comment".into(),
            "collation" => format!(
                "collation {} → {}",
                shown(&b.collation),
                shown(&a.collation)
            ),
            other => other.into(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Text for a `-- ` comment: no line breaks or other control characters, so nothing in it can
/// end the comment.
fn comment_text(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

/// A PostgreSQL string literal; `E'…'` when it holds a backslash, so it reads the same
/// whatever `standard_conforming_strings` is.
fn pg_literal(text: &str) -> String {
    let doubled = text.replace('\'', "''");
    if text.contains('\\') {
        format!("E'{}'", doubled.replace('\\', "\\\\"))
    } else {
        format!("'{doubled}'")
    }
}

/// `name`, `"Name"` or `schema.name` as PostgreSQL writes a qualified name: its parts.
fn pg_name_parts(text: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        let mut part = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            loop {
                match chars.next()? {
                    '"' if chars.peek() == Some(&'"') => {
                        chars.next();
                        part.push('"');
                    }
                    '"' => break,
                    c => part.push(c),
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == '.' {
                    break;
                }
                if !(c.is_alphanumeric() || c == '_' || c == '$') {
                    return None;
                }
                part.push(c);
                chars.next();
            }
            if part.is_empty() {
                return None;
            }
        }
        parts.push(part);
        match chars.next() {
            None => return Some(parts),
            Some('.') => continue,
            Some(_) => return None,
        }
    }
}

/// A column as PostgreSQL writes it in an index: a plain name, or a quoted one.
fn pg_identifier(text: &str) -> bool {
    matches!(pg_name_parts(text), Some(p) if p.len() == 1)
}

/// The part of `pg_get_indexdef` after the table: `USING btree (…) … WHERE …`. The first
/// ` USING ` outside double quotes; names in quotes may hold anything.
fn pg_index_tail(definition: &str) -> Option<&str> {
    let mut quoted = false;
    for (at, c) in definition.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && definition[at..].starts_with(" USING ") {
            return Some(definition[at + 1..].trim_end());
        }
    }
    None
}

/// Whether `text` names `schema.` as a whole word (or `"schema".`).
fn names_schema(text: &str, schema: &str) -> bool {
    let quoted = format!("\"{}\".", schema.replace('"', "\"\""));
    if text.contains(&quoted) {
        return true;
    }
    let bare = format!("{schema}.");
    text.match_indices(&bare).any(|(at, _)| {
        text[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '$' || c == '"'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::script;

    fn col(name: &str, ty: &str, nullable: bool) -> ColumnShape {
        ColumnShape {
            name: name.into(),
            column_type: ty.into(),
            nullable,
            ..Default::default()
        }
    }

    fn primary(columns: &[&str]) -> IndexShape {
        IndexShape {
            name: "PRIMARY".into(),
            columns: columns.iter().map(|c| c.to_string()).collect(),
            unique: true,
            primary: true,
            lengths: vec![None; columns.len()],
            descending: vec![false; columns.len()],
            method: "BTREE".into(),
            ..Default::default()
        }
    }

    fn index(name: &str, columns: &[&str], unique: bool) -> IndexShape {
        IndexShape {
            name: name.into(),
            columns: columns.iter().map(|c| c.to_string()).collect(),
            unique,
            lengths: vec![None; columns.len()],
            descending: vec![false; columns.len()],
            method: "BTREE".into(),
            ..Default::default()
        }
    }

    fn key(name: &str, columns: &[&str], references: &str, on_delete: &str) -> KeyShape {
        KeyShape {
            name: name.into(),
            columns: columns.iter().map(|c| c.to_string()).collect(),
            references: references.into(),
            ref_columns: vec!["id".into(); columns.len()],
            on_delete: on_delete.into(),
            on_update: "NO ACTION".into(),
        }
    }

    fn table(
        name: &str,
        columns: Vec<ColumnShape>,
        indexes: Vec<IndexShape>,
        keys: Vec<KeyShape>,
    ) -> TableShape {
        TableShape {
            name: name.into(),
            columns,
            indexes,
            foreign_keys: keys,
        }
    }

    fn mysql_script(source: &Shape, target: &Shape) -> Script {
        script(
            Engine::Mysql,
            &Side {
                shape: source,
                database: "dev",
                schema: None,
                label: "Local › dev",
            },
            &Side {
                shape: target,
                database: "live",
                schema: None,
                label: "Server › live",
            },
        )
        .unwrap()
    }

    fn pg_script(source: &Shape, target: &Shape) -> Script {
        script(
            Engine::Postgres,
            &Side {
                shape: source,
                database: "app",
                schema: Some("dev"),
                label: "Local › app › dev",
            },
            &Side {
                shape: target,
                database: "app",
                schema: Some("live"),
                label: "Server › app › live",
            },
        )
        .unwrap()
    }

    /// The statements the console would run: comments dropped by its own splitter.
    fn live(engine: Engine, sql: &str) -> Vec<String> {
        script::split(engine, sql)
            .into_iter()
            // From its first word: the comments that lead it are not part of it.
            .map(|s| s.text[s.body - s.start..].trim().to_string())
            .collect()
    }

    fn shop() -> (Shape, Shape) {
        let customers = table(
            "customers",
            vec![col("id", "int", false), col("name", "varchar(80)", false)],
            vec![primary(&["id"])],
            vec![],
        );
        let source = Shape {
            tables: vec![
                customers.clone(),
                table(
                    "orders",
                    vec![
                        ColumnShape {
                            extra: "auto_increment".into(),
                            ..col("id", "int", false)
                        },
                        col("customer_id", "int", false),
                        col("total", "decimal(10,2)", false),
                        ColumnShape {
                            default: Some("new".into()),
                            charset: Some("utf8mb4".into()),
                            collation: Some("utf8mb4_unicode_ci".into()),
                            ..col("note", "varchar(200)", true)
                        },
                    ],
                    vec![
                        primary(&["id"]),
                        index("idx_customer", &["customer_id"], false),
                    ],
                    vec![key("fk_customer", &["customer_id"], "customers", "CASCADE")],
                ),
                table(
                    "tags",
                    vec![col("id", "int", false), col("label", "varchar(40)", false)],
                    vec![primary(&["id"]), index("label", &["label"], true)],
                    vec![],
                ),
            ],
            views: vec!["v_totals".into()],
        };
        let target = Shape {
            tables: vec![
                customers,
                table(
                    "orders",
                    vec![
                        ColumnShape {
                            extra: "auto_increment".into(),
                            ..col("id", "int", false)
                        },
                        col("customer_id", "int", false),
                        col("total", "int", true),
                        col("legacy", "text", true),
                    ],
                    vec![
                        primary(&["id"]),
                        index("idx_customer", &["customer_id"], false),
                        index("idx_legacy", &["legacy"], false),
                    ],
                    vec![key(
                        "fk_customer",
                        &["customer_id"],
                        "customers",
                        "SET NULL",
                    )],
                ),
                table("old_log", vec![col("id", "int", false)], vec![], vec![]),
            ],
            views: vec![],
        };
        (source, target)
    }

    #[test]
    fn mysql_makes_the_target_like_the_source() {
        let (source, target) = shop();
        let s = mysql_script(&source, &target);
        let statements = live(Engine::Mysql, &s.sql);
        assert_eq!(s.statements, statements.len(), "{}", s.sql);
        assert_eq!(
            statements,
            [
                "ALTER TABLE `live`.`orders` DROP FOREIGN KEY `fk_customer`",
                "CREATE TABLE `live`.`tags` (\n  `id` int NOT NULL,\n  `label` varchar(40) NOT NULL,\n  PRIMARY KEY (`id`),\n  UNIQUE KEY `label` (`label`)\n)",
                "ALTER TABLE `live`.`orders`\n  MODIFY COLUMN `total` decimal(10,2) NOT NULL,\n  ADD COLUMN `note` varchar(200) CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci NULL DEFAULT 'new'",
                "ALTER TABLE `live`.`orders`\n  ADD CONSTRAINT `fk_customer` FOREIGN KEY (`customer_id`) REFERENCES `live`.`customers` (`id`) ON DELETE CASCADE ON UPDATE NO ACTION",
            ],
            "{}",
            s.sql
        );
        // What only the target has, and the view, are notes with the drop commented out.
        assert_eq!(s.notes, 4, "{}", s.sql);
        assert!(
            s.sql
                .contains("-- ALTER TABLE `live`.`orders` DROP COLUMN `legacy`;"),
            "{}",
            s.sql
        );
        assert!(
            s.sql
                .contains("-- ALTER TABLE `live`.`orders` DROP INDEX `idx_legacy`;"),
            "{}",
            s.sql
        );
        assert!(
            s.sql.contains("-- DROP TABLE `live`.`old_log`;"),
            "{}",
            s.sql
        );
        assert!(
            s.sql.contains("-- View v_totals: only the source has it."),
            "{}",
            s.sql
        );
        assert!(s.sql.starts_with("-- PuriCat structure compare"));
        assert!(s
            .sql
            .contains("-- Target: Server › live\n-- Source: Local › dev\n"));
    }

    #[test]
    fn no_table_or_column_is_dropped() {
        let (source, target) = shop();
        // Both ways round: whatever only one side has is never dropped from the other.
        for (s, engine) in [
            (mysql_script(&source, &target), Engine::Mysql),
            (mysql_script(&target, &source), Engine::Mysql),
            (pg_script(&source, &target), Engine::Postgres),
            (pg_script(&target, &source), Engine::Postgres),
        ] {
            for statement in live(engine, &s.sql) {
                let upper = statement.to_ascii_uppercase();
                assert!(
                    !upper.contains("DROP TABLE") && !upper.contains("DROP COLUMN"),
                    "{statement}"
                );
            }
        }
    }

    #[test]
    fn alike_sides_give_nothing_to_run() {
        let (source, _) = shop();
        let s = mysql_script(&source, &source);
        assert_eq!((s.statements, s.notes), (0, 0));
        assert!(live(Engine::Mysql, &s.sql).is_empty());
        assert!(s.sql.contains("-- Nothing to run"));
    }

    #[test]
    fn a_name_cannot_break_out_of_a_comment() {
        let evil = "x\nDROP TABLE customers; --";
        let source = Shape {
            tables: vec![],
            views: vec![evil.into()],
        };
        let target = Shape {
            tables: vec![table(evil, vec![col(evil, "int", true)], vec![], vec![])],
            views: vec![format!("{evil}\r\u{2028}")],
        };
        for (s, engine) in [
            (mysql_script(&source, &target), Engine::Mysql),
            (pg_script(&source, &target), Engine::Postgres),
        ] {
            assert_eq!(s.statements, 0, "{}", s.sql);
            assert!(live(engine, &s.sql).is_empty(), "{}", s.sql);
            assert!(
                s.sql.lines().all(|l| l.is_empty() || l.starts_with("-- ")),
                "{}",
                s.sql
            );
        }
        // In a statement the name is quoted, line break and all.
        let s = mysql_script(&target, &source);
        assert_eq!(live(Engine::Mysql, &s.sql), ["CREATE TABLE `live`.`x\nDROP TABLE customers; --` (\n  `x\nDROP TABLE customers; --` int NULL\n)"]);
    }

    #[test]
    fn mysql_what_cannot_be_written_is_a_note() {
        let generated = ColumnShape {
            extra: "VIRTUAL GENERATED".into(),
            generated: true,
            ..col("total2", "int", true)
        };
        let expression_default = ColumnShape {
            default: Some("uuid()".into()),
            default_expression: true,
            extra: "DEFAULT_GENERATED".into(),
            ..col("token", "varchar(36)", true)
        };
        let mut expression_index = index("by_lower", &["(expression)"], false);
        expression_index.method = "BTREE".into();
        let mut hash = index("by_hash", &["a"], false);
        hash.method = "HASH".into();
        let source = Shape {
            tables: vec![table(
                "t",
                vec![col("a", "int", true), generated, expression_default],
                vec![expression_index, hash],
                vec![key("fk_other", &["a"], "otherdb.parent", "CASCADE")],
            )],
            views: vec![],
        };
        let target = Shape {
            tables: vec![table("t", vec![col("a", "int", true)], vec![], vec![])],
            views: vec![],
        };
        let s = mysql_script(&source, &target);
        assert_eq!(s.statements, 0, "{}", s.sql);
        assert_eq!(s.notes, 5, "{}", s.sql);
        for why in [
            "column total2 not added: a generated column",
            "column token not added: The default of “token” is an expression",
            "index by_lower not made: it holds an expression",
            "index by_hash not made: a HASH index",
            "foreign key fk_other not added: it refers to otherdb.parent, outside the compared database",
        ] {
            assert!(s.sql.contains(why), "{why}\n{}", s.sql);
        }
    }

    #[test]
    fn mysql_index_parts_and_kinds() {
        let mut prefix = index("by_title", &["title", "year"], false);
        prefix.lengths = vec![Some(20), None];
        prefix.descending = vec![false, true];
        let mut text = index("ft_body", &["body"], false);
        text.method = "FULLTEXT".into();
        let source = Shape {
            tables: vec![table(
                "posts",
                vec![
                    col("title", "varchar(200)", true),
                    col("year", "int", true),
                    col("body", "text", true),
                ],
                vec![prefix, text],
                vec![],
            )],
            views: vec![],
        };
        let target = Shape {
            tables: vec![table(
                "posts",
                source.tables[0].columns.clone(),
                vec![],
                vec![],
            )],
            views: vec![],
        };
        let s = mysql_script(&source, &target);
        assert_eq!(
            live(Engine::Mysql, &s.sql),
            ["ALTER TABLE `live`.`posts`\n  ADD INDEX `by_title` (`title`(20), `year` DESC),\n  ADD FULLTEXT INDEX `ft_body` (`body`)"],
            "{}",
            s.sql
        );
    }

    #[test]
    fn an_index_of_the_same_name_is_replaced_and_a_primary_key_added_only_where_none() {
        let source = Shape {
            tables: vec![table(
                "t",
                vec![col("id", "int", false), col("email", "varchar(80)", true)],
                vec![primary(&["id"]), index("email", &["email"], true)],
                vec![],
            )],
            views: vec![],
        };
        let mut target = Shape {
            tables: vec![table(
                "t",
                source.tables[0].columns.clone(),
                vec![index("email", &["email"], false)],
                vec![],
            )],
            views: vec![],
        };
        let s = mysql_script(&source, &target);
        assert_eq!(
            live(Engine::Mysql, &s.sql),
            ["ALTER TABLE `live`.`t`\n  ADD PRIMARY KEY (`id`),\n  DROP INDEX `email`,\n  ADD UNIQUE INDEX `email` (`email`)"],
            "{}",
            s.sql
        );
        // Another primary key on the target: changed by hand.
        target.tables[0].indexes.push(primary(&["email"]));
        let s = mysql_script(&source, &target);
        assert!(
            s.sql
                .contains("the primary keys differ (source: id; target: email)"),
            "{}",
            s.sql
        );
        assert!(
            !live(Engine::Mysql, &s.sql)
                .iter()
                .any(|x| x.contains("PRIMARY")),
            "{}",
            s.sql
        );
    }

    #[test]
    fn mysql_before_8_writes_current_timestamp_without_the_marker() {
        let stamp = ColumnShape {
            default: Some("CURRENT_TIMESTAMP".into()),
            ..col("made", "timestamp", false)
        };
        let source = Shape {
            tables: vec![table(
                "t",
                vec![col("id", "int", false), stamp],
                vec![],
                vec![],
            )],
            views: vec![],
        };
        let target = Shape {
            tables: vec![table("t", vec![col("id", "int", false)], vec![], vec![])],
            views: vec![],
        };
        let s = mysql_script(&source, &target);
        assert_eq!(live(Engine::Mysql, &s.sql), ["ALTER TABLE `live`.`t`\n  ADD COLUMN `made` timestamp NOT NULL DEFAULT CURRENT_TIMESTAMP"]);
    }

    fn pg_primary(columns: &[&str], table: &str) -> IndexShape {
        IndexShape {
            name: format!("{table}_pkey"),
            columns: columns.iter().map(|c| c.to_string()).collect(),
            unique: true,
            primary: true,
            definition: Some(format!(
                "CREATE UNIQUE INDEX {table}_pkey ON dev.{table} USING btree ({})",
                columns.join(", ")
            )),
            ..Default::default()
        }
    }

    #[test]
    fn postgres_makes_the_target_like_the_source() {
        let serial = ColumnShape {
            default: Some("nextval('tags_id_seq'::regclass)".into()),
            default_expression: true,
            sequence: Some(("dev".into(), "tags_id_seq".into())),
            ..col("id", "integer", false)
        };
        let lower = IndexShape {
            name: "tags_lower".into(),
            columns: vec!["lower((label)::text)".into()],
            definition: Some("CREATE INDEX tags_lower ON dev.tags USING btree (lower((label)::text)) WHERE (label IS NOT NULL)".into()),
            ..Default::default()
        };
        let source = Shape {
            tables: vec![
                table(
                    "tags",
                    vec![
                        serial,
                        ColumnShape {
                            comment: Some("it's shown".into()),
                            ..col("label", "character varying(40)", true)
                        },
                    ],
                    vec![pg_primary(&["id"], "tags"), lower],
                    vec![],
                ),
                table(
                    "orders",
                    vec![
                        ColumnShape {
                            extra: "identity by default".into(),
                            ..col("id", "bigint", false)
                        },
                        ColumnShape {
                            default: Some("0".into()),
                            ..col("total", "numeric(10,2)", false)
                        },
                        ColumnShape {
                            default: Some("'new'::text".into()),
                            ..col("status", "text", false)
                        },
                        col("tag_id", "integer", true),
                    ],
                    vec![pg_primary(&["id"], "orders")],
                    vec![key("orders_tag_id_fkey", &["tag_id"], "tags", "SET NULL")],
                ),
            ],
            views: vec![],
        };
        let target = Shape {
            tables: vec![table(
                "orders",
                vec![
                    ColumnShape {
                        extra: "identity by default".into(),
                        ..col("id", "bigint", false)
                    },
                    ColumnShape {
                        default: Some("0".into()),
                        ..col("total", "integer", true)
                    },
                    col("tag_id", "integer", true),
                ],
                vec![pg_primary(&["id"], "orders")],
                vec![],
            )],
            views: vec![],
        };
        let s = pg_script(&source, &target);
        assert_eq!(
            live(Engine::Postgres, &s.sql),
            [
                "CREATE SEQUENCE IF NOT EXISTS \"live\".\"tags_id_seq\"",
                "CREATE TABLE \"live\".\"tags\" (\n  \"id\" integer DEFAULT nextval('\"live\".\"tags_id_seq\"'::regclass) NOT NULL,\n  \"label\" character varying(40),\n  PRIMARY KEY (id)\n)",
                "CREATE INDEX \"tags_lower\" ON \"live\".\"tags\" USING btree (lower((label)::text)) WHERE (label IS NOT NULL)",
                "ALTER SEQUENCE \"live\".\"tags_id_seq\" OWNED BY \"live\".\"tags\".\"id\"",
                "COMMENT ON COLUMN \"live\".\"tags\".\"label\" IS 'it''s shown'",
                "ALTER TABLE \"live\".\"orders\" ALTER COLUMN \"total\" DROP DEFAULT",
                "ALTER TABLE \"live\".\"orders\" ALTER COLUMN \"total\" TYPE numeric(10,2) USING \"total\"::numeric(10,2)",
                "ALTER TABLE \"live\".\"orders\" ALTER COLUMN \"total\" SET NOT NULL",
                "ALTER TABLE \"live\".\"orders\" ALTER COLUMN \"total\" SET DEFAULT 0",
                "ALTER TABLE \"live\".\"orders\" ADD COLUMN \"status\" text DEFAULT 'new'::text NOT NULL",
                "ALTER TABLE \"live\".\"orders\" ADD CONSTRAINT \"orders_tag_id_fkey\" FOREIGN KEY (\"tag_id\") REFERENCES \"live\".\"tags\" (\"id\") ON DELETE SET NULL ON UPDATE NO ACTION",
            ],
            "{}",
            s.sql
        );
        assert_eq!(s.notes, 0, "{}", s.sql);
    }

    #[test]
    fn postgres_what_cannot_be_written_is_a_note() {
        let source = Shape {
            tables: vec![table(
                "t",
                vec![
                    col("id", "integer", false),
                    // A type of the source's schema, and a sequence for an existing table.
                    col("mood", "dev.mood", true),
                    ColumnShape {
                        default: Some("nextval('t_n_seq'::regclass)".into()),
                        sequence: Some(("dev".into(), "t_n_seq".into())),
                        ..col("n", "integer", false)
                    },
                    ColumnShape {
                        default: Some("nextval('other.seq'::regclass)".into()),
                        sequence: Some(("other".into(), "seq".into())),
                        ..col("m", "integer", false)
                    },
                    ColumnShape {
                        extra: "identity always".into(),
                        ..col("k", "integer", false)
                    },
                ],
                vec![IndexShape {
                    name: "t_big".into(),
                    columns: vec!["id".into()],
                    definition: Some(
                        "CREATE INDEX t_big ON dev.t USING btree (id) TABLESPACE fast".into(),
                    ),
                    ..Default::default()
                }],
                vec![],
            )],
            views: vec![],
        };
        let target = Shape {
            tables: vec![table(
                "t",
                vec![col("id", "integer", false), col("k", "integer", false)],
                vec![],
                vec![],
            )],
            views: vec![],
        };
        let s = pg_script(&source, &target);
        assert_eq!(s.statements, 0, "{}", s.sql);
        for why in [
            "column mood not added: its type names the source's schema (dev.mood)",
            "column n not added: its default takes numbers from a sequence",
            "column m not added: its default takes numbers from a sequence of another schema",
            "column k (extras  → identity always) not changed: an identity or generated column",
            "index t_big not made: it is in a tablespace of its own",
        ] {
            assert!(s.sql.contains(why), "{why}\n{}", s.sql);
        }
        assert_eq!(s.notes, 5);
    }

    #[test]
    fn helpers() {
        assert_eq!(
            pg_name_parts("dev.\"Tags_Seq\""),
            Some(vec!["dev".into(), "Tags_Seq".into()])
        );
        assert_eq!(pg_name_parts("\"a\"\"b\""), Some(vec!["a\"b".into()]));
        assert_eq!(pg_name_parts("a b"), None);
        assert!(pg_identifier("\"Name\"") && pg_identifier("id") && !pg_identifier("lower(x)"));
        assert_eq!(
            pg_index_tail("CREATE INDEX \"x USING y\" ON dev.t USING gin (doc)"),
            Some("USING gin (doc)")
        );
        assert!(names_schema("dev.mood", "dev") && names_schema("x::\"dev\".mood", "dev"));
        assert!(!names_schema("'data.x'::text", "a") && !names_schema("devx.y", "dev"));
        assert_eq!(pg_literal("a\\b'c"), "E'a\\\\b''c'");
        assert_eq!(
            comment_text("a\nb\r\u{2028}c"),
            "a\u{FFFD}b\u{FFFD}\u{FFFD}c"
        );
    }
}
