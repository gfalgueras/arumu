//! SQLite always, and PostgreSQL when `ARUMU_TEST_PG=host:port:user:password`
//! is set: the same journey through both.

use std::sync::Arc;

use arumu_core::*;

async fn run(driver: &Connection, database: &str, sql: &str) -> Result<Vec<QueryOutput>> {
    let mut runs = driver
        .execute(Some(database), &[sql.to_owned()], &CancelHandle::default())
        .await?;
    runs.remove(0).outcome
}

async fn apply(driver: &Connection, database: &str, change: SchemaChange) -> Vec<ColumnInfo> {
    let statements = driver
        .schema_change_sql(database, "child", &change)
        .unwrap();
    let runs = driver
        .execute(Some(database), &statements, &CancelHandle::default())
        .await
        .unwrap();
    for (sql, run) in statements.iter().zip(&runs) {
        assert!(run.outcome.is_ok(), "{sql}: {:?}", run.outcome);
    }
    driver.columns(database, "child").await.unwrap()
}

fn query(database: &str, table: &str, filter: &str) -> TableQuery {
    TableQuery {
        database: database.into(),
        table: table.into(),
        limit: 2,
        offset: 0,
        sort: vec![Sort {
            column: "id".into(),
            direction: SortDirection::Descending,
        }],
        filter: filter.into(),
    }
}

fn text(value: &str) -> Value {
    Value::text(value)
}

/// Expects empty tables `parent (id)` and `child (id, parent_id, name)`.
async fn journey(driver: &Connection, db: &str) {
    let names = |t: &str| {
        let mut names: Vec<String> = t.split(' ').map(str::to_owned).collect();
        names.sort();
        names
    };
    // Every engine offers the types the picker needs, and each type once.
    let types: Vec<&str> = driver
        .column_types()
        .iter()
        .flat_map(|family| family.types.iter().copied())
        .collect();
    assert!(types.iter().any(|t| t.starts_with("INT")), "{types:?}");
    assert!(types.contains(&"TEXT"), "{types:?}");
    let mut unique = types.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), types.len(), "repeated type in {types:?}");
    assert!(!driver.supports_unsigned());

    let tables = driver.tables(db).await.unwrap();
    let mut found: Vec<String> = tables.into_iter().map(|t| t.name).collect();
    found.sort();
    assert_eq!(found, names("child parent"));

    let columns = driver.columns(db, "child").await.unwrap();
    assert_eq!(columns.len(), 3);
    assert!(columns[0].primary_key && !columns[2].nullable);

    // Grid edits bind their values.
    let insert = |id: &str, name: &str| RowEdit::Insert {
        values: vec![
            ("id".into(), CellValue::Value(text(id))),
            ("name".into(), CellValue::Value(text(name))),
        ],
    };
    for (id, name) in [("1", "o'neil"), ("2", "b\\c"), ("3", "Cy")] {
        assert_eq!(
            driver
                .apply_row_edit(db, "child", &insert(id, name))
                .await
                .unwrap(),
            1
        );
    }
    let update = RowEdit::Update {
        key: vec![("id".into(), text("3"))],
        column: "name".into(),
        value: CellValue::Expr("upper('dee')".into()),
    };
    assert_eq!(
        driver.apply_row_edit(db, "child", &update).await.unwrap(),
        1
    );
    let page = driver.table_data(&query(db, "child", "")).await.unwrap();
    assert_eq!(page.total, 3);
    assert_eq!(page.data.rows[0][2], text("DEE"));
    assert_eq!(page.data.rows[1][2], text("b\\c"));
    assert_eq!(page.data.rows[0][1], Value::Null);
    let search = driver
        .table_data(&query(db, "child", "o'ne"))
        .await
        .unwrap();
    assert_eq!(search.total, 1);
    let raw = driver
        .table_data(&query(db, "child", "id > 1"))
        .await
        .unwrap();
    assert_eq!(raw.total, 2);
    let delete = RowEdit::Delete {
        key: vec![("id".into(), text("2"))],
    };
    assert_eq!(
        driver.apply_row_edit(db, "child", &delete).await.unwrap(),
        1
    );

    // Scripts report each statement, and keep their session.
    let script = [
        "BEGIN".to_owned(),
        "DELETE FROM child".to_owned(),
        "ROLLBACK".to_owned(),
        "SELECT * FROM child WHERE id < 0".to_owned(),
        "SELECT nope".to_owned(),
        "SELECT 1".to_owned(),
    ];
    let runs = driver
        .execute(Some(db), &script, &CancelHandle::default())
        .await
        .unwrap();
    assert_eq!(runs.len(), 5);
    assert!(matches!(
        runs[1].outcome.as_ref().unwrap()[0],
        QueryOutput::Done {
            affected_rows: 2,
            ..
        }
    ));
    let QueryOutput::Rows(empty) = &runs[3].outcome.as_ref().unwrap()[0] else {
        panic!("an empty result keeps its columns");
    };
    assert_eq!((empty.columns.len(), empty.rows.len()), (3, 0));
    assert!(runs[4].outcome.is_err());

    // Import is all or nothing.
    let columns = ["id".to_owned(), "name".to_owned()];
    let rows = |ids: &[u32]| -> Vec<Vec<Value>> {
        ids.iter()
            .map(|i| vec![text(&i.to_string()), text("x,y")])
            .collect()
    };
    assert_eq!(
        driver
            .insert_rows(db, "child", &columns, &rows(&[10, 11]))
            .await
            .unwrap(),
        2
    );
    assert!(
        driver
            .insert_rows(db, "child", &columns, &rows(&[12, 1]))
            .await
            .is_err()
    );
    assert_eq!(
        driver
            .table_data(&query(db, "child", ""))
            .await
            .unwrap()
            .total,
        4
    );

    let mut csv = Vec::new();
    let mut all = query(db, "child", "");
    all.sort[0].direction = SortDirection::Ascending;
    let written = transfer::export(
        &**driver,
        all.clone(),
        transfer::ExportFormat::Csv,
        &mut csv,
    )
    .await
    .unwrap();
    assert_eq!(written, 4);
    let csv = String::from_utf8(csv).unwrap();
    assert!(csv.starts_with("id,parent_id,name\n1,,o'neil\n"), "{csv}");
    let mut sql = Vec::new();
    transfer::export(&**driver, all, transfer::ExportFormat::Sql, &mut sql)
        .await
        .unwrap();
    // The exported statements load back.
    run(driver, db, "DELETE FROM child").await.unwrap();
    for line in String::from_utf8(sql).unwrap().lines() {
        run(driver, db, line.trim_end_matches(';')).await.unwrap();
    }
    assert_eq!(
        driver
            .table_data(&query(db, "child", ""))
            .await
            .unwrap()
            .total,
        4
    );

    // Structure.
    let added = ColumnInfo {
        name: "note".into(),
        column_type: "text".into(),
        nullable: true,
        default: Some("'n'".into()),
        ..Default::default()
    };
    let columns = apply(
        driver,
        db,
        SchemaChange::AddColumn {
            column: added,
            position: Position::Unchanged,
        },
    )
    .await;
    let note = columns[3].clone();
    let renamed = ColumnInfo {
        name: "remark".into(),
        ..note.clone()
    };
    let columns = apply(
        driver,
        db,
        SchemaChange::ModifyColumn {
            old: note,
            column: renamed,
            position: Position::Unchanged,
        },
    )
    .await;
    assert_eq!(columns[3].name, "remark");
    let columns = apply(driver, db, SchemaChange::DropColumn("remark".into())).await;
    assert_eq!(columns.len(), 3);

    let index = IndexInfo {
        name: "child_by_name".into(),
        columns: vec!["name".into(), "id".into()],
        kind: IndexKind::Unique,
        descending: vec![false, true],
        ..Default::default()
    };
    apply(driver, db, SchemaChange::AddIndex(index.clone())).await;
    let indexes = driver.indexes(db, "child").await.unwrap();
    let found = indexes.iter().find(|i| i.name == index.name);
    let found = found.unwrap_or_else(|| panic!("{indexes:?}"));
    assert_eq!((&found.columns, found.kind), (&index.columns, index.kind));
    // The order of each column comes back as it was asked for.
    assert_eq!(found.descending, [false, true], "{found:?}");
    assert!(indexes.iter().any(|i| i.kind == IndexKind::Primary));
    let definition = driver.create_statement(db, "child").await.unwrap();
    assert!(definition.starts_with("CREATE TABLE") && definition.contains("child_by_name"));
    apply(driver, db, SchemaChange::DropIndex(index)).await;
    assert_eq!(driver.indexes(db, "child").await.unwrap().len(), 1);
    // Where the engine offers methods, the one asked for is the one reported.
    if let Some(method) = driver
        .index_methods()
        .iter()
        .find(|m| m.eq_ignore_ascii_case("hash"))
    {
        let hashed = IndexInfo {
            name: "child_hashed".into(),
            columns: vec!["name".into()],
            method: (*method).into(),
            ..Default::default()
        };
        apply(driver, db, SchemaChange::AddIndex(hashed)).await;
        let indexes = driver.indexes(db, "child").await.unwrap();
        let found = indexes
            .iter()
            .find(|i| i.name == "child_hashed")
            .expect("the index");
        assert!(found.method.eq_ignore_ascii_case("hash"), "{found:?}");
        apply(driver, db, SchemaChange::DropIndex(found.clone())).await;
    } else {
        assert!(driver.index_methods().is_empty());
    }

    let completions = driver.completions(db).await.unwrap();
    assert_eq!(completions[1], ("parent".into(), vec!["id".into()]));
    assert!(!driver.maintain(db, "child", "ANALYZE").await.is_err());
}

/// A long statement must stop well before it would end.
async fn cancels(driver: Connection, db: &str, slow: &str) {
    let handle = Arc::new(CancelHandle::default());
    let running = tokio::spawn({
        let (driver, handle, db, slow) = (
            driver.clone(),
            handle.clone(),
            db.to_owned(),
            slow.to_owned(),
        );
        async move { driver.execute(Some(&db), &[slow], &handle).await.unwrap() }
    });
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let started = std::time::Instant::now();
    driver.cancel(&handle).await.unwrap();
    let runs = running.await.unwrap();
    assert!(started.elapsed().as_secs() < 5);
    assert!(runs[0].outcome.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite() {
    let path = std::env::temp_dir().join(format!("arumu-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let config = ConnectionConfig {
        file_path: path.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let driver = connect("sqlite", config).await.unwrap();
    for sql in [
        "CREATE TABLE parent (id INTEGER PRIMARY KEY)",
        "CREATE TABLE child (id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES parent (id) \
         ON DELETE CASCADE, name TEXT NOT NULL)",
    ] {
        run(&driver, "main", sql).await.unwrap();
    }
    let keys = driver.foreign_keys("main", "child").await.unwrap();
    assert_eq!(
        (
            keys[0].referenced_table.as_str(),
            keys[0].on_delete.as_str()
        ),
        ("parent", "CASCADE")
    );
    journey(&driver, "main").await;
    let slow = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
                SELECT count(*) FROM n";
    cancels(driver, "main", slow).await;
    std::fs::remove_file(path).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres() {
    let Ok(spec) = std::env::var("ARUMU_TEST_PG") else {
        eprintln!("skipped: ARUMU_TEST_PG is not set");
        return;
    };
    let [host, port, user, password]: [&str; 4] = spec
        .splitn(4, ':')
        .collect::<Vec<_>>()
        .try_into()
        .expect("host:port:user:password");
    let mut config = ConnectionConfig {
        host: host.into(),
        port: port.parse().unwrap(),
        user: user.into(),
        password: password.into(),
        ..Default::default()
    };
    let wrong = ConnectionConfig {
        password: "wrong".into(),
        ..config.clone()
    };
    assert!(connect("postgres", wrong).await.is_err_and(|e| e.is_auth()));

    let admin = connect("postgres", config.clone()).await.unwrap();
    let db = "arumu_core_test";
    run(
        &admin,
        "postgres",
        &format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"),
    )
    .await
    .unwrap();
    run(&admin, "postgres", &format!("CREATE DATABASE {db}"))
        .await
        .unwrap();
    assert!(admin.databases().await.unwrap().contains(&db.to_owned()));
    config.database = Some(db.into());
    let driver = connect("postgres", config).await.unwrap();
    for sql in [
        "CREATE TABLE parent (id int PRIMARY KEY)",
        "CREATE TABLE child (id int PRIMARY KEY, parent_id int, name varchar(40) NOT NULL)",
    ] {
        run(&driver, db, sql).await.unwrap();
    }
    journey(&driver, db).await;

    // Several statements of one change are one transaction.
    let old = driver.columns(db, "child").await.unwrap()[2].clone();
    let new = ColumnInfo {
        name: "title".into(),
        column_type: "text".into(),
        nullable: true,
        default: Some("'t'::text".into()),
        comment: "it's".into(),
        ..old.clone()
    };
    let columns = apply(
        &driver,
        db,
        SchemaChange::ModifyColumn {
            old,
            column: new.clone(),
            position: Position::Unchanged,
        },
    )
    .await;
    assert_eq!(columns[2], new);

    let key = ForeignKey {
        name: "to_parent".into(),
        columns: vec!["parent_id".into()],
        referenced_table: "parent".into(),
        referenced_columns: vec!["id".into()],
        on_delete: "SET NULL".into(),
        ..Default::default()
    };
    apply(&driver, db, SchemaChange::AddForeignKey(key)).await;
    let keys = driver.foreign_keys(db, "child").await.unwrap();
    assert_eq!(
        (keys[0].name.as_str(), keys[0].on_delete.as_str()),
        ("to_parent", "SET NULL")
    );
    apply(
        &driver,
        db,
        SchemaChange::DropForeignKey("to_parent".into()),
    )
    .await;

    assert!(!driver.processes().await.unwrap().rows.is_empty());
    let (settings, status) = driver.variables().await.unwrap();
    assert!(!settings.rows.is_empty() && !status.rows.is_empty());
    cancels(driver.clone(), db, "SELECT pg_sleep(30)").await;
    roles(&driver, db).await;
    partitions(&driver, db).await;

    driver.close().await;
    run(
        &admin,
        "postgres",
        &format!("DROP DATABASE {db} WITH (FORCE)"),
    )
    .await
    .unwrap();
}

async fn state_of(driver: &Connection, table: &str) -> TableState {
    TableState {
        columns: driver.columns("main", table).await.unwrap(),
        indexes: driver.indexes("main", table).await.unwrap(),
        foreign_keys: driver.foreign_keys("main", table).await.unwrap(),
        definition: driver.definition("main", table).await.unwrap(),
    }
}

/// Makes `change` the way the structure view does, as one transaction.
async fn rebuild(driver: &Connection, table: &str, change: SchemaChange) -> Result<()> {
    let state = state_of(driver, table).await;
    let statements = driver.schema_change_sql_for("main", table, &change, &state)?;
    let script = driver.atomic_script(statements);
    let runs = driver
        .execute(Some("main"), &script, &CancelHandle::default())
        .await?;
    for (sql, run) in script.iter().zip(&runs) {
        if let Err(error) = &run.outcome {
            return Err(Error::Invalid(format!("{sql}: {error}")));
        }
    }
    Ok(())
}

async fn count(driver: &Connection, sql: &str) -> String {
    let out = run(driver, "main", sql).await.unwrap();
    match &out[0] {
        QueryOutput::Rows(rows) => match &rows.rows[0][0] {
            Value::Text(text) => text.to_string(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_rebuilds_tables() {
    let path = std::env::temp_dir().join(format!("arumu-rebuild-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let config = ConnectionConfig {
        file_path: path.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let driver = connect("sqlite", config).await.unwrap();
    for sql in [
        "CREATE TABLE shop (id INTEGER PRIMARY KEY, name TEXT NOT NULL, qty TEXT, \
         code TEXT UNIQUE, note TEXT DEFAULT 'none')",
        "CREATE INDEX shop_by_name ON shop (name)",
        "CREATE TABLE log (what TEXT)",
        "CREATE TRIGGER shop_logged AFTER INSERT ON shop BEGIN \
         INSERT INTO log VALUES (new.name); END",
        "CREATE VIEW shop_names AS SELECT name FROM shop",
        "CREATE TABLE line (id INTEGER PRIMARY KEY, shop_id INTEGER, \
         FOREIGN KEY (shop_id) REFERENCES shop (id) ON DELETE CASCADE)",
        "INSERT INTO shop (id, name, qty, code) VALUES (1, 'a', '10', 'x'), (2, 'b', '20', 'y')",
        "INSERT INTO line VALUES (1, 1), (2, 2)",
    ] {
        run(&driver, "main", sql).await.unwrap();
    }
    let column = |driver: &Connection, name: &'static str| {
        let driver = driver.clone();
        async move {
            let columns = driver.columns("main", "shop").await.unwrap();
            columns.into_iter().find(|c| c.name == name)
        }
    };

    // A change of type keeps the rows, the children that cascade from them, the index, the
    // trigger and the view.
    let old = column(&driver, "qty").await.unwrap();
    let new = ColumnInfo {
        column_type: "INTEGER".into(),
        ..old.clone()
    };
    let change = SchemaChange::ModifyColumn {
        old,
        column: new,
        position: Position::Unchanged,
    };
    rebuild(&driver, "shop", change).await.unwrap();
    assert_eq!(column(&driver, "qty").await.unwrap().column_type, "INTEGER");
    assert_eq!(count(&driver, "SELECT sum(qty) FROM shop").await, "30");
    assert_eq!(count(&driver, "SELECT count(*) FROM line").await, "2");
    assert_eq!(count(&driver, "SELECT count(*) FROM shop_names").await, "2");
    let indexes = driver.indexes("main", "shop").await.unwrap();
    assert!(
        indexes.iter().any(|i| i.name == "shop_by_name"),
        "{indexes:?}"
    );
    assert_eq!(
        column(&driver, "note").await.unwrap().default.as_deref(),
        Some("'none'")
    );
    run(
        &driver,
        "main",
        "INSERT INTO shop (name, code) VALUES ('c', 'z')",
    )
    .await
    .unwrap();
    // Two rows were logged before the rebuild, and the trigger still fires after it.
    assert_eq!(count(&driver, "SELECT count(*) FROM log").await, "3");
    assert!(
        run(
            &driver,
            "main",
            "INSERT INTO shop (name, code) VALUES ('d', 'z')"
        )
        .await
        .is_err(),
        "the unique code was lost"
    );
    let keys = driver.foreign_keys("main", "line").await.unwrap();
    assert_eq!(keys[0].on_delete, "CASCADE");

    // A column can be renamed and moved to the front in the same change.
    let old = column(&driver, "qty").await.unwrap();
    let new = ColumnInfo {
        name: "amount".into(),
        ..old.clone()
    };
    let change = SchemaChange::ModifyColumn {
        old,
        column: new,
        position: Position::First,
    };
    rebuild(&driver, "shop", change).await.unwrap();
    let names: Vec<String> = driver
        .columns("main", "shop")
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["amount", "id", "name", "code", "note"]);
    assert_eq!(count(&driver, "SELECT sum(amount) FROM shop").await, "30");

    // A column that is in an index can be dropped, and takes the index with it.
    rebuild(&driver, "shop", SchemaChange::DropColumn("name".into()))
        .await
        .unwrap();
    assert!(column(&driver, "name").await.is_none());
    let indexes = driver.indexes("main", "shop").await.unwrap();
    assert!(
        indexes.iter().all(|i| i.name != "shop_by_name"),
        "{indexes:?}"
    );
    assert_eq!(count(&driver, "SELECT count(*) FROM shop").await, "3");

    // Foreign keys are added and dropped.
    let key = ForeignKey {
        name: "line_other".into(),
        columns: vec!["id".into()],
        referenced_table: "shop".into(),
        referenced_columns: vec!["id".into()],
        on_delete: "SET NULL".into(),
        ..Default::default()
    };
    rebuild(&driver, "line", SchemaChange::AddForeignKey(key))
        .await
        .unwrap();
    let keys = driver.foreign_keys("main", "line").await.unwrap();
    assert_eq!(keys.len(), 2, "{keys:?}");
    let first = keys.iter().find(|k| k.columns == ["shop_id"]).unwrap();
    rebuild(
        &driver,
        "line",
        SchemaChange::DropForeignKey(first.name.clone()),
    )
    .await
    .unwrap();
    let keys = driver.foreign_keys("main", "line").await.unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].columns, ["id"]);
    assert_eq!(count(&driver, "SELECT count(*) FROM line").await, "2");

    // The primary key can be dropped and made again over other columns.
    run(
        &driver,
        "main",
        "CREATE TABLE loose (a INTEGER PRIMARY KEY, b TEXT)",
    )
    .await
    .unwrap();
    run(
        &driver,
        "main",
        "INSERT INTO loose VALUES (1, 'x'), (2, 'y')",
    )
    .await
    .unwrap();
    let key = driver
        .indexes("main", "loose")
        .await
        .unwrap()
        .into_iter()
        .find(|i| i.kind == IndexKind::Primary)
        .unwrap();
    rebuild(&driver, "loose", SchemaChange::DropIndex(key))
        .await
        .unwrap();
    let indexes = driver.indexes("main", "loose").await.unwrap();
    assert!(!indexes.iter().any(|i| i.kind == IndexKind::Primary));
    let key = IndexInfo {
        name: "PRIMARY".into(),
        columns: vec!["b".into()],
        kind: IndexKind::Primary,
        ..Default::default()
    };
    rebuild(&driver, "loose", SchemaChange::AddIndex(key))
        .await
        .unwrap();
    let indexes = driver.indexes("main", "loose").await.unwrap();
    let key = indexes
        .iter()
        .find(|i| i.kind == IndexKind::Primary)
        .unwrap();
    assert_eq!(key.columns, ["b"]);
    assert_eq!(count(&driver, "SELECT count(*) FROM loose").await, "2");

    // A rebuild that would lose a constraint is refused, and a failed one changes nothing.
    run(
        &driver,
        "main",
        "CREATE TABLE checked (n INTEGER CHECK (n > 0), m TEXT)",
    )
    .await
    .unwrap();
    let old = driver.columns("main", "checked").await.unwrap().remove(1);
    let new = ColumnInfo {
        column_type: "INTEGER".into(),
        ..old.clone()
    };
    let refused = rebuild(
        &driver,
        "checked",
        SchemaChange::ModifyColumn {
            old,
            column: new,
            position: Position::Unchanged,
        },
    )
    .await;
    assert!(refused.is_err());
    run(&driver, "main", "INSERT INTO line VALUES (3, NULL)")
        .await
        .unwrap();
    let old = driver.columns("main", "line").await.unwrap().remove(1);
    let new = ColumnInfo {
        nullable: false,
        ..old.clone()
    };
    let failed = rebuild(
        &driver,
        "line",
        SchemaChange::ModifyColumn {
            old,
            column: new,
            position: Position::Unchanged,
        },
    )
    .await;
    assert!(failed.is_err(), "NULLs cannot go in a NOT NULL column");
    assert_eq!(count(&driver, "SELECT count(*) FROM line").await, "3");
    let columns = driver.columns("main", "line").await.unwrap();
    assert!(columns[1].nullable);
    // The foreign keys are on again for the next script.
    assert_eq!(count(&driver, "PRAGMA foreign_keys").await, "1");
    std::fs::remove_file(path).unwrap();
}

/// Roles are the accounts of PostgreSQL: attributes at the server, privileges on a database.
async fn roles(driver: &Connection, db: &str) {
    assert!(driver.supports_accounts());
    let _ = run(driver, db, "DROP ROLE IF EXISTS arumu_probe").await;
    let account = Account {
        name: "arumu_probe".into(),
        host: String::new(),
    };
    let make = |change: AccountChange| async move {
        for sql in driver.account_change_sql(&change).unwrap() {
            run(driver, db, &sql)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
    };
    make(AccountChange::Create {
        account: account.clone(),
        password: "it's \\ ok".into(),
    })
    .await;
    assert!(driver.accounts().await.unwrap().contains(&account));
    assert_eq!(driver.privileges(&account, "").await.unwrap(), ["LOGIN"]);

    make(AccountChange::Grant {
        account: account.clone(),
        scope: String::new(),
        privileges: vec!["CREATEDB".into()],
    })
    .await;
    assert_eq!(
        driver.privileges(&account, "").await.unwrap(),
        ["LOGIN", "CREATEDB"]
    );
    make(AccountChange::Revoke {
        account: account.clone(),
        scope: String::new(),
        privileges: vec!["CREATEDB".into()],
    })
    .await;
    assert_eq!(driver.privileges(&account, "").await.unwrap(), ["LOGIN"]);

    assert!(driver.privileges(&account, db).await.unwrap().is_empty());
    make(AccountChange::Grant {
        account: account.clone(),
        scope: db.into(),
        privileges: vec!["CONNECT".into(), "TEMPORARY".into()],
    })
    .await;
    let mut held = driver.privileges(&account, db).await.unwrap();
    held.sort();
    assert_eq!(held, ["CONNECT", "TEMPORARY"]);
    make(AccountChange::Revoke {
        account: account.clone(),
        scope: db.into(),
        privileges: vec!["TEMPORARY".into()],
    })
    .await;
    assert_eq!(driver.privileges(&account, db).await.unwrap(), ["CONNECT"]);
    make(AccountChange::Password {
        account: account.clone(),
        password: "other".into(),
    })
    .await;
    let bad = AccountChange::Grant {
        account: account.clone(),
        scope: db.into(),
        privileges: vec!["SUPERUSER".into()],
    };
    assert!(driver.account_change_sql(&bad).is_err());

    // A role that holds a privilege cannot be dropped until it is revoked.
    make(AccountChange::Revoke {
        account: account.clone(),
        scope: db.into(),
        privileges: vec!["CONNECT".into()],
    })
    .await;
    make(AccountChange::Drop(account.clone())).await;
    assert!(!driver.accounts().await.unwrap().contains(&account));
}

async fn partitions(driver: &Connection, db: &str) {
    for sql in [
        "CREATE TABLE sales (id INT, year INT) PARTITION BY RANGE (year)",
        "CREATE TABLE sales_old PARTITION OF sales FOR VALUES FROM (MINVALUE) TO (2000)",
        "CREATE TABLE sales_new PARTITION OF sales FOR VALUES FROM (2000) TO (MAXVALUE)",
    ] {
        run(driver, db, sql).await.unwrap();
    }
    let parts = driver.partitions(db, "sales").await.unwrap();
    let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["sales_new", "sales_old"]);
    assert_eq!(parts[0].method, "RANGE");
    assert_eq!(parts[0].expression, "year");
    assert!(parts[1].bounds.contains("2000"), "{:?}", parts[1]);
    assert!(parts[0].size_bytes.is_some());
    run(driver, db, "DROP TABLE sales").await.unwrap();
    assert!(driver.partitions(db, "child").await.unwrap().is_empty());
}
