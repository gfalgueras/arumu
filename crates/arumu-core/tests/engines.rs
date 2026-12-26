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

    driver.close().await;
    run(
        &admin,
        "postgres",
        &format!("DROP DATABASE {db} WITH (FORCE)"),
    )
    .await
    .unwrap();
}
