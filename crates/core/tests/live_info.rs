//! The information view of a table or a view against real servers: the facts the server
//! keeps, foreign keys in both directions, the views that use a table and what a view uses,
//! and triggers. Every database created here is named `puricat_it_<random>` and dropped.

use puricat_core::db::info::{DependencyKind, TableInfo};
use puricat_core::db::routines::{Routine, RoutineKind};
use puricat_core::db::{ObjectKind, Session, TableRef};
use puricat_core::model::{ConnectionProfile, Engine};
use serde_json::json;
use sqlx::{Connection, Executor};

fn target(engine: Engine, var: &str) -> Option<(ConnectionProfile, Option<String>)> {
    let spec = std::env::var(var).ok()?;
    let (user, rest) = spec.split_once('@')?;
    let (host, port) = rest.rsplit_once(':')?;
    let profile = serde_json::from_value(json!({
        "name": "integration", "engine": engine, "host": host,
        "port": port.parse::<u16>().ok()?, "username": user,
    }))
    .ok()?;
    Some((profile, std::env::var(format!("{var}_PASSWORD")).ok()))
}

fn scratch_name() -> String {
    format!(
        "puricat_it_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    )
}

/// `name → other table (columns → columns) delete/update`, short enough to compare.
fn links(list: &[puricat_core::db::info::Link]) -> Vec<String> {
    list.iter()
        .map(|l| {
            format!(
                "{} {}.{} ({}) → ({}) {}/{}",
                l.name,
                l.table.schema.as_deref().unwrap_or(&l.table.database),
                l.table.name,
                l.columns.join(","),
                l.ref_columns.join(","),
                l.on_delete.as_deref().unwrap_or("-"),
                l.on_update.as_deref().unwrap_or("-"),
            )
        })
        .collect()
}

fn uses(info: &[puricat_core::db::info::Dependency]) -> Vec<(String, DependencyKind)> {
    info.iter()
        .map(|d| (d.table.name.clone(), d.kind))
        .collect()
}

fn triggers(info: &TableInfo) -> Vec<String> {
    info.triggers
        .iter()
        .map(|t| format!("{} {} {}", t.name, t.timing, t.events))
        .collect()
}

#[tokio::test]
async fn mysql_table_information() {
    let Some((profile, password)) = target(Engine::Mysql, "PURICAT_TEST_MYSQL") else {
        eprintln!("skipped: PURICAT_TEST_MYSQL is not set");
        return;
    };
    let mut opts = sqlx::mysql::MySqlConnectOptions::new()
        .host(&profile.host)
        .port(profile.port)
        .username(&profile.username);
    if let Some(pw) = &password {
        opts = opts.password(pw);
    }
    let mut admin = sqlx::MySqlConnection::connect_with(&opts).await.unwrap();
    let db = scratch_name();
    admin
        .execute(format!("CREATE DATABASE `{db}` CHARACTER SET utf8mb4").as_str())
        .await
        .unwrap();
    let d = db.clone();

    let outcome = tokio::spawn(async move {
        let mut conn = sqlx::MySqlConnection::connect_with(&opts.database(&d)).await.unwrap();
        for sql in [
            "CREATE TABLE customers (id INT PRIMARY KEY, name VARCHAR(40)) COMMENT = 'people who buy'",
            "CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, note TEXT, \
               CONSTRAINT fk_orders_customer FOREIGN KEY (customer_id) REFERENCES customers (id) \
                 ON DELETE SET NULL ON UPDATE CASCADE) AUTO_INCREMENT = 50",
            "CREATE TABLE order_lines (order_id INT, n INT, PRIMARY KEY (order_id, n), \
               CONSTRAINT fk_lines_order FOREIGN KEY (order_id) REFERENCES orders (id) ON DELETE CASCADE)",
            "CREATE VIEW recent AS SELECT o.id, c.name FROM orders o JOIN customers c ON c.id = o.customer_id",
            "CREATE VIEW recent_names AS SELECT name FROM recent",
            "CREATE TRIGGER orders_stamp BEFORE INSERT ON orders FOR EACH ROW SET NEW.note = COALESCE(NEW.note, '')",
            "CREATE TRIGGER orders_touch BEFORE UPDATE ON orders FOR EACH ROW SET NEW.note = COALESCE(NEW.note, '')",
            "CREATE FUNCTION order_label(code VARCHAR(20)) RETURNS VARCHAR(30) DETERMINISTIC RETURN CONCAT('#', code)",
            "CREATE PROCEDURE recent_orders(IN how_many INT) SELECT id FROM orders ORDER BY id DESC LIMIT how_many",
        ] {
            conn.execute(sql).await.unwrap();
        }
        let session = Session::connect(&profile, password.as_deref()).await.unwrap();
        let t = |name: &str| TableRef { database: d.clone(), schema: None, name: name.into() };
        let info = |name: &str, kind: ObjectKind| {
            let (session, table) = (&session, t(name));
            async move { session.table_info(&table, kind).await.unwrap() }
        };

        let orders = info("orders", ObjectKind::Table).await;
        assert!(orders.exact, "MySQL 8.0.13 and later keep what a view uses");
        assert_eq!(orders.facts.engine.as_deref(), Some("InnoDB"));
        assert!(orders.facts.collation.as_deref().is_some_and(|c| c.starts_with("utf8mb4")));
        assert_eq!(orders.facts.next_id.as_deref(), Some("50"));
        assert!(orders.facts.created.is_some());
        assert_eq!(
            links(&orders.references),
            [format!("fk_orders_customer {d}.customers (customer_id) → (id) SET NULL/CASCADE")]
        );
        assert_eq!(
            links(&orders.referenced_by),
            [format!("fk_lines_order {d}.order_lines (order_id) → (id) CASCADE/NO ACTION")]
        );
        assert_eq!(uses(&orders.used_by), [("recent".to_string(), DependencyKind::View)]);
        assert!(orders.uses.is_empty());
        assert_eq!(triggers(&orders), ["orders_stamp BEFORE INSERT", "orders_touch BEFORE UPDATE"]);

        let customers = info("customers", ObjectKind::Table).await;
        assert_eq!(customers.facts.comment.as_deref(), Some("people who buy"));
        assert!(customers.references.is_empty());
        assert_eq!(customers.referenced_by.len(), 1);
        assert_eq!(uses(&customers.used_by), [("recent".to_string(), DependencyKind::View)]);

        // A view: what it reads, tables and views told apart, and the views that read it.
        let recent = info("recent", ObjectKind::View).await;
        assert_eq!(
            uses(&recent.uses),
            [("customers".to_string(), DependencyKind::Table), ("orders".to_string(), DependencyKind::Table)]
        );
        assert_eq!(uses(&recent.used_by), [("recent_names".to_string(), DependencyKind::View)]);
        assert_eq!(recent.facts.engine, None);
        let names = info("recent_names", ObjectKind::View).await;
        assert_eq!(uses(&names.uses), [("recent".to_string(), DependencyKind::View)]);

        // A table with nothing tied to it.
        let lines = info("order_lines", ObjectKind::Table).await;
        assert!(lines.referenced_by.is_empty() && lines.used_by.is_empty() && lines.triggers.is_empty());
        assert_eq!(lines.references.len(), 1);

        // Routines and triggers of the database, and their text.
        let routines = session.list_routines(&d, None).await.unwrap();
        assert_eq!(
            routines.iter().map(|r| (r.name.as_str(), r.kind, r.table.as_deref())).collect::<Vec<_>>(),
            [
                ("order_label", RoutineKind::Function, None),
                ("recent_orders", RoutineKind::Procedure, None),
                ("orders_stamp", RoutineKind::Trigger, Some("orders")),
                ("orders_touch", RoutineKind::Trigger, Some("orders")),
            ]
        );
        for (name, part) in [
            ("order_label", "FUNCTION `order_label`(code VARCHAR(20)) RETURNS varchar(30)"),
            ("recent_orders", "PROCEDURE `recent_orders`(IN how_many INT)"),
            ("orders_stamp", "TRIGGER `orders_stamp` BEFORE INSERT ON `orders`"),
        ] {
            let routine = routines.iter().find(|r| r.name == name).unwrap();
            let text = session.routine_definition(&d, routine).await.unwrap();
            assert!(text.sql.contains(part), "{name}: {}", text.sql);
            assert_eq!(serde_json::to_value(text.source).unwrap(), "routine");
        }
        // A name the listing did not give is not found, and a quote in it is only a name.
        let ghost = Routine { id: "no`pe".into(), name: "no`pe".into(), kind: RoutineKind::Procedure, arguments: None, table: None };
        assert!(session.routine_definition(&d, &ghost).await.is_err());
        session.close().await;
    })
    .await;
    admin
        .execute(format!("DROP DATABASE IF EXISTS `{db}`").as_str())
        .await
        .unwrap();
    outcome.unwrap();
}

#[tokio::test]
async fn postgres_table_information() {
    let Some((profile, password)) = target(Engine::Postgres, "PURICAT_TEST_POSTGRES") else {
        eprintln!("skipped: PURICAT_TEST_POSTGRES is not set");
        return;
    };
    let opts = |database: &str| {
        let mut o = sqlx::postgres::PgConnectOptions::new()
            .host(&profile.host)
            .port(profile.port)
            .username(&profile.username)
            .database(database);
        if let Some(pw) = &password {
            o = o.password(pw);
        }
        o
    };
    let mut admin = sqlx::PgConnection::connect_with(&opts("postgres"))
        .await
        .unwrap();
    let db = scratch_name();
    admin
        .execute(format!("CREATE DATABASE \"{db}\"").as_str())
        .await
        .unwrap();
    let (d, o) = (db.clone(), opts(&db));
    let (p, pw) = (profile.clone(), password.clone());

    let outcome = tokio::spawn(async move {
        let mut conn = sqlx::PgConnection::connect_with(&o).await.unwrap();
        conn.execute(
            "CREATE SCHEMA shop; CREATE SCHEMA other; \
             CREATE TABLE shop.customers (id int PRIMARY KEY, name text); \
             COMMENT ON TABLE shop.customers IS 'people who buy'; \
             CREATE TABLE shop.orders (id int PRIMARY KEY, customer_id int, note text, \
               CONSTRAINT fk_orders_customer FOREIGN KEY (customer_id) REFERENCES shop.customers (id) \
                 ON DELETE SET NULL ON UPDATE CASCADE); \
             CREATE TABLE other.lines (order_id int, n int, PRIMARY KEY (order_id, n), \
               CONSTRAINT fk_lines_order FOREIGN KEY (order_id) REFERENCES shop.orders (id) ON DELETE CASCADE); \
             CREATE VIEW shop.recent AS SELECT o.id, c.name FROM shop.orders o JOIN shop.customers c ON c.id = o.customer_id; \
             CREATE VIEW shop.recent_names AS SELECT name FROM shop.recent; \
             CREATE MATERIALIZED VIEW shop.totals AS SELECT customer_id, count(*) AS n FROM shop.orders GROUP BY 1; \
             CREATE FUNCTION shop.stamp() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$; \
             CREATE TRIGGER orders_stamp BEFORE INSERT OR UPDATE ON shop.orders FOR EACH ROW EXECUTE FUNCTION shop.stamp();",
        )
        .await
        .unwrap();
        let session = Session::connect(&p, pw.as_deref()).await.unwrap();
        let t = |schema: &str, name: &str| TableRef {
            database: d.clone(),
            schema: Some(schema.into()),
            name: name.into(),
        };
        let info = |schema: &str, name: &str, kind: ObjectKind| {
            let (session, table) = (&session, t(schema, name));
            async move { session.table_info(&table, kind).await.unwrap() }
        };

        let orders = info("shop", "orders", ObjectKind::Table).await;
        assert!(orders.exact);
        assert_eq!(orders.facts.owner.as_deref(), Some(p.username.as_str()));
        assert!(orders.facts.total_bytes.is_some_and(|b| b > 0), "{:?}", orders.facts);
        assert_eq!(
            links(&orders.references),
            ["fk_orders_customer shop.customers (customer_id) → (id) SET NULL/CASCADE"]
        );
        // From another schema.
        assert_eq!(
            links(&orders.referenced_by),
            ["fk_lines_order other.lines (order_id) → (id) CASCADE/NO ACTION"]
        );
        assert_eq!(
            uses(&orders.used_by),
            [("recent".to_string(), DependencyKind::View), ("totals".to_string(), DependencyKind::Matview)]
        );
        assert_eq!(triggers(&orders), ["orders_stamp BEFORE INSERT OR UPDATE"]);

        let customers = info("shop", "customers", ObjectKind::Table).await;
        assert_eq!(customers.facts.comment.as_deref(), Some("people who buy"));
        assert_eq!(uses(&customers.used_by), [("recent".to_string(), DependencyKind::View)]);

        let recent = info("shop", "recent", ObjectKind::View).await;
        assert_eq!(
            uses(&recent.uses),
            [("customers".to_string(), DependencyKind::Table), ("orders".to_string(), DependencyKind::Table)]
        );
        assert_eq!(uses(&recent.used_by), [("recent_names".to_string(), DependencyKind::View)]);
        assert_eq!(recent.facts.total_bytes, None);
        let totals = info("shop", "totals", ObjectKind::Matview).await;
        assert_eq!(uses(&totals.uses), [("orders".to_string(), DependencyKind::Table)]);
        assert!(totals.facts.total_bytes.is_some());

        assert!(session
            .table_info(&t("shop", "nope"), ObjectKind::Table)
            .await
            .is_err());

        // Routines: the trigger function, an overload told apart by its arguments, the trigger.
        conn.execute(
            "CREATE FUNCTION shop.twice(n int) RETURNS int LANGUAGE sql AS 'SELECT n * 2'; \
             CREATE FUNCTION shop.twice(t text) RETURNS text LANGUAGE sql AS 'SELECT t || t'; \
             CREATE PROCEDURE shop.touch() LANGUAGE sql AS 'SELECT 1';",
        )
        .await
        .unwrap();
        let routines = session.list_routines(&d, Some("shop")).await.unwrap();
        assert_eq!(
            routines
                .iter()
                .map(|r| (r.name.as_str(), r.kind, r.arguments.as_deref(), r.table.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("stamp", RoutineKind::Function, Some(""), None),
                ("touch", RoutineKind::Procedure, Some(""), None),
                ("twice", RoutineKind::Function, Some("n integer"), None),
                ("twice", RoutineKind::Function, Some("t text"), None),
                ("orders_stamp", RoutineKind::Trigger, None, Some("orders")),
            ]
        );
        let text_twice = routines.iter().find(|r| r.arguments.as_deref() == Some("t text")).unwrap();
        let text = session.routine_definition(&d, text_twice).await.unwrap();
        assert!(text.sql.starts_with("CREATE OR REPLACE FUNCTION shop.twice(t text)"), "{}", text.sql);
        let trigger = routines.iter().find(|r| r.kind == RoutineKind::Trigger).unwrap();
        let text = session.routine_definition(&d, trigger).await.unwrap();
        assert_eq!(text.sql, "CREATE TRIGGER orders_stamp BEFORE INSERT OR UPDATE ON shop.orders FOR EACH ROW EXECUTE FUNCTION shop.stamp();");
        // An id is an oid: anything else is refused before the server is asked.
        let forged = Routine { id: "1; DROP TABLE x".into(), ..text_twice.clone() };
        assert!(matches!(session.routine_definition(&d, &forged).await, Err(puricat_core::Error::Invalid(_))));
        session.close().await;
    })
    .await;
    admin
        .execute(format!("DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)").as_str())
        .await
        .unwrap();
    outcome.unwrap();
}
