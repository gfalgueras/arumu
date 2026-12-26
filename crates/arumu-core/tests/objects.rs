//! Creating and dropping what a server holds, through each engine: SQLite always, PostgreSQL
//! with `ARUMU_TEST_PG` and MySQL/MariaDB with `ARUMU_TEST_MYSQL` (`host:port:user:password`).

use arumu_core::*;

async fn run(driver: &Connection, database: Option<&str>, statements: Vec<String>) -> Result<()> {
    let runs = driver
        .execute(database, &statements, &CancelHandle::default())
        .await?;
    for run in runs {
        run.outcome?;
    }
    Ok(())
}

async fn server(engine: &str, variable: &str) -> Option<Connection> {
    let spec = std::env::var(variable).ok()?;
    let [host, port, user, password]: [&str; 4] =
        spec.splitn(4, ':').collect::<Vec<_>>().try_into().ok()?;
    let config = ConnectionConfig {
        host: host.into(),
        port: port.parse().ok()?,
        user: user.into(),
        password: password.into(),
        ..Default::default()
    };
    Some(connect(engine, config).await.expect("test server"))
}

/// Creates a database, sees it listed, and drops it.
async fn databases(driver: &Connection) {
    let name = "arumu_objects_db";
    let _ = run(driver, None, vec![driver.drop_database_sql(name).unwrap()]).await;
    assert!(driver.can_manage_databases());

    // Every FLUSH is accepted by the server.
    if driver.syntax() == sql::Syntax::MySql {
        for flush in sql::objects::Flush::ALL {
            // HOSTS is gone from newer servers; the others must work.
            let result = run(driver, None, vec![flush.sql().to_owned()]).await;
            if flush != sql::objects::Flush::Hosts {
                result.unwrap_or_else(|e| panic!("{}: {e}", flush.sql()));
            }
        }
    }

    // The commands that ran so far are counted, with their share.
    let commands = driver.command_statistics().await.unwrap();
    if driver.syntax() == sql::Syntax::MySql {
        assert!(
            commands
                .iter()
                .any(|(name, _)| name == "create_db" || name == "select" || name == "drop_db"),
            "{commands:?}"
        );
    }
    assert!(
        commands.iter().all(|(_, value)| value.ends_with('%')),
        "{commands:?}"
    );

    assert!(driver.create_database_sql("  ", None, None).is_err());
    assert!(
        driver
            .create_database_sql("x", Some("utf8; DROP"), None)
            .is_err()
    );

    let sql = driver.create_database_sql(name, None, None).unwrap();
    run(driver, None, vec![sql]).await.unwrap();
    assert!(driver.databases().await.unwrap().contains(&name.to_owned()));
    // A second one with the same name is the server's to refuse.
    let again = driver.create_database_sql(name, None, None).unwrap();
    assert!(run(driver, None, vec![again]).await.is_err());

    run(driver, None, vec![driver.drop_database_sql(name).unwrap()])
        .await
        .unwrap();
    assert!(!driver.databases().await.unwrap().contains(&name.to_owned()));
    copies(driver, driver, ("arumu_copy_a", "arumu_copy_b")).await;
}

/// A table with rows goes from one database to another, structure first and then the rows.
async fn copies(source: &Connection, target: &Connection, (from, to): (&str, &str)) {
    for (driver, name) in [(source, from), (target, to)] {
        if driver.can_manage_databases() {
            let _ = run(driver, None, vec![driver.drop_database_sql(name).unwrap()]).await;
            run(
                driver,
                None,
                vec![driver.create_database_sql(name, None, None).unwrap()],
            )
            .await
            .unwrap();
        }
    }
    run(
        source,
        Some(from),
        vec![
            "CREATE TABLE pets (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL)".into(),
            "INSERT INTO pets VALUES (1, 'rex'), (2, 'it''s')".into(),
        ],
    )
    .await
    .unwrap();
    let rows = transfer::copy_table_to(source, from, "pets", target, to, true)
        .await
        .unwrap();
    assert_eq!(rows, 2);
    let page = target
        .table_data(&TableQuery {
            database: to.into(),
            table: "pets".into(),
            limit: 10,
            offset: 0,
            sort: vec![],
            filter: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(page.total, 2);
    assert!(
        page.data
            .rows
            .iter()
            .any(|r| matches!(&r[1], Value::Text(t) if &**t == "it's"))
    );
    // The structure came along, and the name is taken now.
    assert_eq!(target.columns(to, "pets").await.unwrap().len(), 2);
    assert!(
        transfer::copy_table_to(source, from, "pets", target, to, false)
            .await
            .is_err()
    );
    for (driver, name) in [(source, from), (target, to)] {
        if driver.can_manage_databases() {
            run(driver, None, vec![driver.drop_database_sql(name).unwrap()])
                .await
                .unwrap();
        }
    }
}

/// Makes each kind of object the engine has, finds it, reads its definition and drops it.
async fn objects(driver: &Connection, db: &str, statements: Vec<String>, kinds: &[ObjectKind]) {
    run(driver, Some(db), statements).await.unwrap();
    let found = driver.objects(db).await.unwrap();
    for kind in kinds {
        let object = found
            .iter()
            .find(|o| o.kind == *kind)
            .unwrap_or_else(|| panic!("no {kind:?} in {found:?}"));
        let definition = driver.object_definition(db, object).await.unwrap();
        assert!(
            definition
                .to_lowercase()
                .contains(&object.name.to_lowercase())
                || *kind == ObjectKind::Trigger,
            "{kind:?}: {definition}"
        );
        assert!(!definition.trim().is_empty(), "{kind:?} has no definition");
    }
    // A table is not one of them, and nothing is made twice.
    assert!(found.iter().all(|o| o.name != "pets"), "{found:?}");
    // Each one can be written again from its definition, and is the same afterwards.
    for object in &found {
        let definition = driver.object_definition(db, object).await.unwrap();
        let script = sql::objects::edit_script(&**driver, db, object, &definition).unwrap();
        let statements: Vec<String> = sql::split_statements(&script, driver.syntax())
            .into_iter()
            .map(str::to_owned)
            .collect();
        run(driver, Some(db), statements)
            .await
            .unwrap_or_else(|e| panic!("{object:?}: {e}\n{script}"));
    }
    let mut again = driver.objects(db).await.unwrap();
    again.sort_by(|a, b| a.name.cmp(&b.name));
    let mut before = found.clone();
    before.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(again, before);
    // What the engine can hold has a template to start from, and the ones that stand alone run.
    for kind in sql::objects::object_kinds(driver.syntax()) {
        let template = sql::objects::new_object(&**driver, db, *kind).unwrap();
        if *kind != ObjectKind::Trigger {
            let statements: Vec<String> = sql::split_statements(&template, driver.syntax())
                .into_iter()
                .map(str::to_owned)
                .collect();
            run(driver, Some(db), statements)
                .await
                .unwrap_or_else(|e| panic!("{kind:?}: {e}\n{template}"));
        }
    }
    let found = driver.objects(db).await.unwrap();
    // A trigger goes before the function it runs.
    let mut found = found;
    found.sort_by_key(|o| o.kind != ObjectKind::Trigger);
    for object in &found {
        let sql = driver.drop_object_sql(db, object).unwrap();
        run(driver, Some(db), vec![sql])
            .await
            .unwrap_or_else(|e| panic!("{object:?}: {e}"));
    }
    assert!(driver.objects(db).await.unwrap().is_empty());
}

/// Copies, renames, empties and drops tables of `db`, which must be empty of tables.
async fn tables(driver: &Connection, db: &str) {
    // Every engine says which version it is.
    let info = driver.server_info().await.unwrap();
    let version = info.iter().find(|(name, _)| name == "Version");
    assert!(version.is_some_and(|(_, v)| !v.is_empty()), "{info:?}");
    let go = |statements: Vec<String>| run(driver, Some(db), statements);
    let names = || async {
        let mut names: Vec<String> = driver
            .tables(db)
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        names.sort();
        names
    };
    let count = |table: &str| {
        let sql = format!("SELECT count(*) FROM {}", driver.escape_identifier(table));
        let driver = driver.clone();
        async move {
            let runs = driver
                .execute(Some(db), &[sql], &CancelHandle::default())
                .await
                .unwrap();
            match &runs[0].outcome {
                Ok(outputs) => match &outputs[0] {
                    QueryOutput::Rows(rows) => match &rows.rows[0][0] {
                        Value::Text(n) => n.parse::<u64>().unwrap(),
                        other => panic!("{other:?}"),
                    },
                    other => panic!("{other:?}"),
                },
                Err(error) => panic!("{error}"),
            }
        }
    };
    go(vec![
        "CREATE TABLE pets (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL)".into(),
        "INSERT INTO pets VALUES (1, 'rex'), (2, 'tom')".into(),
    ])
    .await
    .unwrap();

    // Each table says what it is: its name and kind at least, and more where the engine knows.
    let details = driver.table_details(db).await.unwrap();
    let column = |name: &str| details.columns.iter().position(|c| c == name);
    let (name, kind) = (column("Name").unwrap(), column("Kind").unwrap());
    let pets = details
        .rows
        .iter()
        .find(|row| matches!(&row[name], Value::Text(t) if &**t == "pets"))
        .unwrap_or_else(|| panic!("{details:?}"));
    assert!(
        matches!(&pets[kind], Value::Text(t) if t.contains("TABLE")),
        "{pets:?}"
    );

    // Text is found in the columns that hold it, whatever its case, and `%` is only a percent.
    let found = search::find_text(driver, db, "REX", |_| {}).await.unwrap();
    assert_eq!(
        found,
        [search::Hit {
            table: "pets".into(),
            column: "name".into(),
            rows: 1
        }]
    );
    let numbers = search::find_text(driver, db, "2", |_| {}).await.unwrap();
    assert!(
        numbers.iter().any(|h| h.column == "id" && h.rows == 1),
        "{numbers:?}"
    );
    assert!(
        search::find_text(driver, db, "%", |_| {})
            .await
            .unwrap()
            .is_empty()
    );
    assert!(search::find_text(driver, db, "", |_| {}).await.is_err());

    // A check is added, listed, refuses what it should, and dropped.
    assert_eq!(
        driver.supports_checks(),
        driver.syntax() != sql::Syntax::Sqlite
    );
    if driver.supports_checks() {
        assert!(driver.checks(db, "pets").await.unwrap().is_empty());
        let check = CheckConstraint {
            name: "positive_id".into(),
            expression: "id > 0".into(),
        };
        for statement in driver
            .schema_change_sql(db, "pets", &SchemaChange::AddCheck(check))
            .unwrap()
        {
            go(vec![statement]).await.unwrap();
        }
        let listed = driver.checks(db, "pets").await.unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].name, "positive_id");
        assert!(listed[0].expression.contains("id"), "{listed:?}");
        assert!(
            go(vec!["INSERT INTO pets VALUES (-1, 'bad')".into()])
                .await
                .is_err()
        );
        for statement in driver
            .schema_change_sql(db, "pets", &SchemaChange::DropCheck("positive_id".into()))
            .unwrap()
        {
            go(vec![statement]).await.unwrap();
        }
        assert!(driver.checks(db, "pets").await.unwrap().is_empty());
        let none = CheckConstraint::default();
        assert!(
            driver
                .schema_change_sql(db, "pets", &SchemaChange::AddCheck(none))
                .is_err()
        );
    }

    // The statements to start from are valid on the engine, and change nothing as they stand.
    let columns = driver.columns(db, "pets").await.unwrap();
    for template in sql::objects::Template::ALL {
        let sql = driver.template_sql(template, db, "pets", &columns);
        assert!(sql.contains("pets"), "{sql}");
        if template != sql::objects::Template::Insert {
            go(vec![sql.clone()])
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
    }
    assert_eq!(count("pets").await, 2);

    // A dump makes the tables again, rows included, when it is run on an empty database.
    go(vec!["INSERT INTO pets VALUES (3, 'it''s \\ \"q\"')".into()])
        .await
        .unwrap();
    let mut dump = Vec::new();
    let finished = std::sync::atomic::AtomicUsize::new(0);
    let options = transfer::DumpOptions {
        rows_per_insert: 2,
        ..Default::default()
    };
    let tables = vec!["pets".to_owned()];
    let rows = transfer::dump(&**driver, db, &tables, options, &finished, &mut dump)
        .await
        .unwrap();
    assert_eq!(
        (rows, finished.load(std::sync::atomic::Ordering::Relaxed)),
        (3, 1)
    );
    let text = String::from_utf8(dump).unwrap();
    assert!(text.contains("DROP TABLE IF EXISTS"), "{text}");
    // Two rows to an INSERT: three rows take two statements.
    assert_eq!(text.matches("INSERT INTO").count(), 2, "{text}");
    assert!(!text.contains("CREATE DATABASE"), "{text}");
    let before = driver.columns(db, "pets").await.unwrap();
    let statements: Vec<String> = sql::split_statements(&text, driver.syntax())
        .into_iter()
        .map(str::to_owned)
        .collect();
    go(statements)
        .await
        .unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(count("pets").await, 3);
    assert_eq!(
        driver.columns(db, "pets").await.unwrap().len(),
        before.len()
    );
    // The data alone leaves the structure out.
    let mut data = Vec::new();
    let only = transfer::DumpOptions {
        structure: false,
        drop: false,
        ..options
    };
    transfer::dump(&**driver, db, &tables, only, &finished, &mut data)
        .await
        .unwrap();
    let data = String::from_utf8(data).unwrap();
    assert!(
        data.contains("INSERT INTO") && !data.contains("CREATE"),
        "{data}"
    );
    // A dump can start with the database, where the engine has them to switch to.
    let mut with_db = Vec::new();
    let named = transfer::DumpOptions {
        create_database: true,
        structure: false,
        ..options
    };
    transfer::dump(&**driver, db, &tables, named, &finished, &mut with_db)
        .await
        .unwrap();
    let with_db = String::from_utf8(with_db).unwrap();
    assert_eq!(
        with_db.contains("CREATE DATABASE IF NOT EXISTS"),
        driver.syntax() == sql::Syntax::MySql,
        "{with_db}"
    );
    // Several columns sort together, each in its own direction.
    go(vec!["INSERT INTO pets VALUES (4, 'rex')".into()])
        .await
        .unwrap();
    let query = TableQuery {
        database: db.to_owned(),
        table: "pets".into(),
        limit: 10,
        offset: 0,
        sort: vec![
            Sort {
                column: "name".into(),
                direction: SortDirection::Ascending,
            },
            Sort {
                column: "id".into(),
                direction: SortDirection::Descending,
            },
        ],
        filter: String::new(),
    };
    let page = driver.table_data(&query).await.unwrap();
    let ids: Vec<String> = page
        .data
        .rows
        .iter()
        .map(|r| match &r[0] {
            Value::Text(t) => t.to_string(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(ids, ["3", "4", "1", "2"]);
    go(vec!["DELETE FROM pets WHERE id IN (3, 4)".into()])
        .await
        .unwrap();

    // The options of a table are read and changed where the engine has any.
    match driver.table_options(db, "pets").await.unwrap() {
        None => {
            let options = TableOptions::default();
            assert!(
                driver
                    .schema_change_sql(
                        db,
                        "pets",
                        &SchemaChange::SetOptions {
                            old: options.clone(),
                            new: options,
                        }
                    )
                    .is_err()
            );
        }
        Some(old) => {
            let mut new = old.clone();
            new.comment = Some("a 'quoted' note".into());
            if old.engine.is_some() {
                new.collation = Some("utf8mb4_bin".into());
                new.row_format = Some("COMPACT".into());
            }
            let change = SchemaChange::SetOptions {
                old: old.clone(),
                new: new.clone(),
            };
            go(driver.schema_change_sql(db, "pets", &change).unwrap())
                .await
                .unwrap();
            let now = driver.table_options(db, "pets").await.unwrap().unwrap();
            assert_eq!(now.comment, new.comment);
            if old.engine.is_some() {
                assert_eq!(now.collation, new.collation);
                assert_eq!(now.row_format, new.row_format);
                assert_eq!(now.engine, old.engine);
            }
        }
    }
    let _ = driver.engines().await.unwrap();

    // A script reports how far it got, and stops at the statement that fails.
    let handle = CancelHandle::default();
    let script: Vec<String> = ["SELECT 1", "SELECT 2", "SELEC nope", "SELECT 4"]
        .map(String::from)
        .into();
    let runs = driver.execute(Some(db), &script, &handle).await.unwrap();
    assert_eq!((runs.len(), handle.done()), (3, 3));
    assert!(runs[2].outcome.is_err());
    // Told to go on after errors, it runs them all and says which failed.
    let handle = CancelHandle::default();
    handle.keep_going(true);
    let runs = driver.execute(Some(db), &script, &handle).await.unwrap();
    assert_eq!((runs.len(), handle.done()), (4, 4));
    let failed: Vec<bool> = runs.iter().map(|r| r.outcome.is_err()).collect();
    assert_eq!(failed, [false, false, true, false]);
    // A script that was cancelled does not go on, whatever it was told.
    let handle = CancelHandle::default();
    handle.keep_going(true);
    driver.cancel(&handle).await.unwrap();
    let runs = driver.execute(Some(db), &script, &handle).await.unwrap();
    assert_eq!(runs.len(), 1);

    // A new table starts with a key that counts up by itself.
    go(vec![driver.create_table_sql(db, "fresh").unwrap()])
        .await
        .unwrap();
    let columns = driver.columns(db, "fresh").await.unwrap();
    assert_eq!(columns.len(), 1, "{columns:?}");
    assert!(columns[0].name == "id" && columns[0].primary_key);
    go(vec![driver.drop_table_sql(db, "fresh").unwrap()])
        .await
        .unwrap();
    assert!(driver.create_table_sql(db, "  ").is_err());

    // A copy of the structure alone, and one with the rows.
    let create = driver.create_statement(db, "pets").await.unwrap();
    let sql = driver
        .copy_table_sql(db, "pets", "pets_bare", false, &create)
        .unwrap();
    go(sql).await.unwrap();
    let sql = driver
        .copy_table_sql(db, "pets", "pets_full", true, &create)
        .unwrap();
    go(sql).await.unwrap();
    assert_eq!(names().await, ["pets", "pets_bare", "pets_full"]);
    assert_eq!(count("pets_bare").await, 0);
    assert_eq!(count("pets_full").await, 2);
    // The copy keeps the key and the columns.
    let columns = driver.columns(db, "pets_full").await.unwrap();
    assert!(
        columns[0].primary_key && !columns[1].nullable,
        "{columns:?}"
    );
    // A name that is taken is the server's to refuse.
    assert!(
        go(driver
            .copy_table_sql(db, "pets", "pets_full", false, &create)
            .unwrap())
        .await
        .is_err()
    );

    // Renamed, then emptied, then dropped.
    go(vec![
        driver.rename_table_sql(db, "pets_bare", "strays").unwrap(),
    ])
    .await
    .unwrap();
    assert_eq!(names().await, ["pets", "pets_full", "strays"]);
    go(driver.truncate_table_sql(db, "pets_full").unwrap())
        .await
        .unwrap();
    assert_eq!(count("pets_full").await, 0);
    assert_eq!(count("pets").await, 2);
    for table in ["pets", "pets_full", "strays"] {
        go(vec![driver.drop_table_sql(db, table).unwrap()])
            .await
            .unwrap();
    }
    assert!(names().await.is_empty());

    assert!(driver.rename_table_sql(db, "a", " ").is_err());
    assert!(driver.drop_table_sql(db, "").is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_copies_a_table_to_another_file() {
    let open = |name: &str| {
        let path = std::env::temp_dir().join(format!("arumu-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        connect(
            "sqlite",
            ConnectionConfig {
                file_path: path.to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
    };
    let (source, target) = (open("copy-a").await.unwrap(), open("copy-b").await.unwrap());
    copies(&source, &target, ("main", "main")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_has_no_databases_to_manage() {
    let path = std::env::temp_dir().join(format!("arumu-objects-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let config = ConnectionConfig {
        file_path: path.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let driver = connect("sqlite", config).await.unwrap();
    assert!(!driver.can_manage_databases());
    assert!(driver.create_database_sql("x", None, None).is_err());
    assert!(driver.drop_database_sql("x").is_err());
    tables(&driver, "main").await;
    run(
        &driver,
        Some("main"),
        vec![
            "CREATE TABLE pets (id INTEGER PRIMARY KEY, name TEXT)".into(),
            "CREATE TABLE log (note TEXT)".into(),
        ],
    )
    .await
    .unwrap();
    objects(
        &driver,
        "main",
        vec![
            "CREATE VIEW names AS SELECT name FROM pets".into(),
            "CREATE TRIGGER noted AFTER INSERT ON pets BEGIN INSERT INTO log VALUES (new.name); END"
                .into(),
        ],
        &[ObjectKind::View, ObjectKind::Trigger],
    )
    .await;
    assert!(
        driver
            .drop_object_sql(
                "main",
                &DbObject {
                    kind: ObjectKind::Event,
                    name: "e".into(),
                    detail: None
                }
            )
            .is_err()
    );
    std::fs::remove_file(path).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_databases() {
    let Some(driver) = server("postgres", "ARUMU_TEST_PG").await else {
        eprintln!("skipped: ARUMU_TEST_PG is not set");
        return;
    };
    databases(&driver).await;
    // A database of its own, so that the tables made here do not meet others.
    let db = "arumu_objects_tables";
    let _ = run(&driver, None, vec![driver.drop_database_sql(db).unwrap()]).await;
    run(
        &driver,
        None,
        vec![driver.create_database_sql(db, None, None).unwrap()],
    )
    .await
    .unwrap();
    tables(&driver, db).await;
    run(
        &driver,
        Some(db),
        vec![
            "CREATE TABLE pets (id int PRIMARY KEY, name text)".into(),
            "CREATE TABLE log (note text)".into(),
        ],
    )
    .await
    .unwrap();
    objects(
        &driver,
        db,
        vec![
            "CREATE VIEW names AS SELECT name FROM pets".into(),
            "CREATE FUNCTION twice(x int) RETURNS int LANGUAGE sql AS 'SELECT x * 2'".into(),
            "CREATE PROCEDURE note(t text) LANGUAGE sql AS 'INSERT INTO log VALUES (t)'".into(),
            "CREATE FUNCTION noted() RETURNS trigger LANGUAGE plpgsql AS \
             'BEGIN INSERT INTO log VALUES (new.name); RETURN new; END'"
                .into(),
            "CREATE TRIGGER noted AFTER INSERT ON pets FOR EACH ROW EXECUTE FUNCTION noted()"
                .into(),
        ],
        &[
            ObjectKind::View,
            ObjectKind::Function,
            ObjectKind::Procedure,
            ObjectKind::Trigger,
        ],
    )
    .await;
    run(&driver, None, vec![driver.drop_database_sql(db).unwrap()])
        .await
        .unwrap();
    let sql = driver
        .create_database_sql("arumu_enc", Some("UTF8"), None)
        .unwrap();
    assert!(sql.contains("TEMPLATE template0 ENCODING 'UTF8'"), "{sql}");
}

#[tokio::test(flavor = "multi_thread")]
async fn mysql_databases() {
    let Some(driver) = server("mysql", "ARUMU_TEST_MYSQL").await else {
        eprintln!("skipped: ARUMU_TEST_MYSQL is not set");
        return;
    };
    databases(&driver).await;
    let db = "arumu_objects_tables";
    let _ = run(&driver, None, vec![driver.drop_database_sql(db).unwrap()]).await;
    run(
        &driver,
        None,
        vec![driver.create_database_sql(db, None, None).unwrap()],
    )
    .await
    .unwrap();
    tables(&driver, db).await;
    run(
        &driver,
        Some(db),
        vec![
            "CREATE TABLE pets (id INT PRIMARY KEY, name VARCHAR(20))".into(),
            "CREATE TABLE log (note VARCHAR(20))".into(),
        ],
    )
    .await
    .unwrap();
    objects(
        &driver,
        db,
        vec![
            "CREATE VIEW names AS SELECT name FROM pets".into(),
            "CREATE PROCEDURE note(t VARCHAR(20)) INSERT INTO log VALUES (t)".into(),
            "CREATE FUNCTION twice(x INT) RETURNS INT DETERMINISTIC RETURN x * 2".into(),
            "CREATE TRIGGER noted AFTER INSERT ON pets FOR EACH ROW INSERT INTO log VALUES (NEW.name)"
                .into(),
            "CREATE EVENT later ON SCHEDULE EVERY 1 DAY DO SELECT 1".into(),
        ],
        &[
            ObjectKind::View,
            ObjectKind::Procedure,
            ObjectKind::Function,
            ObjectKind::Trigger,
            ObjectKind::Event,
        ],
    )
    .await;
    run(&driver, None, vec![driver.drop_database_sql(db).unwrap()])
        .await
        .unwrap();

    // A database's collation is read and changed.
    let name = "arumu_objects_alter";
    let _ = run(&driver, None, vec![driver.drop_database_sql(name).unwrap()]).await;
    let create = driver
        .create_database_sql(name, Some("latin1"), Some("latin1_swedish_ci"))
        .unwrap();
    run(&driver, None, vec![create]).await.unwrap();
    assert_eq!(
        driver.database_collation(name).await.unwrap().as_deref(),
        Some("latin1_swedish_ci")
    );
    let alter = driver
        .alter_database_sql(name, Some("latin1"), Some("latin1_general_ci"))
        .unwrap();
    assert_eq!(
        alter,
        "ALTER DATABASE `arumu_objects_alter` CHARACTER SET latin1 COLLATE latin1_general_ci"
    );
    run(&driver, None, vec![alter]).await.unwrap();
    assert_eq!(
        driver.database_collation(name).await.unwrap().as_deref(),
        Some("latin1_general_ci")
    );
    assert!(driver.alter_database_sql(name, None, None).is_err());
    run(&driver, None, vec![driver.drop_database_sql(name).unwrap()])
        .await
        .unwrap();

    // Collations come with their character set, one of them the default.
    let collations = driver.collations().await.unwrap();
    assert!(collations.iter().any(|c| c.charset == "utf8mb4"));
    assert!(
        collations
            .iter()
            .any(|c| c.charset == "latin1" && c.is_default)
    );
    let sql = driver
        .create_database_sql(
            "arumu_objects_cs",
            Some("latin1"),
            Some("latin1_general_ci"),
        )
        .unwrap();
    assert_eq!(
        sql,
        "CREATE DATABASE `arumu_objects_cs` CHARACTER SET latin1 COLLATE latin1_general_ci"
    );
    let _ = run(
        &driver,
        None,
        vec![driver.drop_database_sql("arumu_objects_cs").unwrap()],
    )
    .await;
    run(&driver, None, vec![sql]).await.unwrap();
    run(
        &driver,
        None,
        vec![driver.drop_database_sql("arumu_objects_cs").unwrap()],
    )
    .await
    .unwrap();
}

/// A connection the server closed is opened again by the next statement. MySQL keeps no idle
/// connection (its pool holds none), so each statement opens its own and there is nothing to lose.
async fn survives_a_closed_connection(engine: &str, variable: &str) {
    let Some(driver) = server(engine, variable).await else {
        eprintln!("skipped: {variable} is not set");
        return;
    };
    let Some(killer) = server(engine, variable).await else {
        return;
    };
    let id = |driver: &Connection| {
        let sql = if driver.syntax() == sql::Syntax::MySql {
            "SELECT CONNECTION_ID()"
        } else {
            "SELECT pg_backend_pid()"
        };
        let driver = driver.clone();
        async move {
            let runs = driver
                .execute(None, &[sql.to_owned()], &Default::default())
                .await
                .unwrap();
            let Ok(outputs) = &runs[0].outcome else {
                panic!("{:?}", runs[0].outcome);
            };
            let QueryOutput::Rows(rows) = &outputs[0] else {
                panic!("{outputs:?}");
            };
            match &rows.rows[0][0] {
                Value::Text(id) => id.parse::<u64>().unwrap(),
                other => panic!("{other:?}"),
            }
        }
    };
    let before = id(&driver).await;
    killer.kill_process(before).await.unwrap();
    // The server needs a moment to drop it.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let mut after = None;
    for _ in 0..2 {
        let runs = driver
            .execute(None, &["SELECT 1".to_owned()], &Default::default())
            .await;
        if runs.is_ok_and(|runs| runs[0].outcome.is_ok()) {
            after = Some(id(&driver).await);
            break;
        }
    }
    let after = after.expect("the connection to come back");
    assert_ne!(before, after);
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_survives_a_closed_connection() {
    survives_a_closed_connection("postgres", "ARUMU_TEST_PG").await;
}

fn config_of(variable: &str) -> Option<ConnectionConfig> {
    let spec = std::env::var(variable).ok()?;
    let [host, port, user, password]: [&str; 4] =
        spec.splitn(4, ':').collect::<Vec<_>>().try_into().ok()?;
    Some(ConnectionConfig {
        host: host.into(),
        port: port.parse().ok()?,
        user: user.into(),
        password: password.into(),
        ..Default::default()
    })
}

/// The first cell of what `sql` answers.
async fn first_cell(driver: &Connection, sql: &str) -> Result<String> {
    let runs = driver
        .execute(None, &[sql.to_owned()], &Default::default())
        .await?;
    match runs.into_iter().next().unwrap().outcome?.first() {
        Some(QueryOutput::Rows(rows)) => match &rows.rows[0][0] {
            Value::Text(text) => Ok(text.to_string()),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// A startup script runs on each connection that opens, and a statement past the limit stops.
async fn limits(engine: &str, config: ConnectionConfig, startup: &str, read: &str, slow: &str) {
    let config = ConnectionConfig {
        startup: startup.into(),
        query_timeout: 1,
        ..config
    };
    let driver = connect(engine, config).await.unwrap();
    assert_eq!(first_cell(&driver, read).await.unwrap(), "41");

    let started = std::time::Instant::now();
    let error = first_cell(&driver, slow).await.unwrap_err();
    assert!(matches!(error, Error::Timeout(1)), "{error:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    // What comes after still works.
    assert_eq!(first_cell(&driver, read).await.unwrap(), "41");

    // A startup script that fails keeps the connection from opening.
    let broken = ConnectionConfig {
        startup: "THIS IS NOT SQL".into(),
        ..config_for_failure(engine)
    };
    assert!(connect(engine, broken).await.is_err());
}

fn config_for_failure(engine: &str) -> ConnectionConfig {
    match engine {
        "mysql" => config_of("ARUMU_TEST_MYSQL"),
        "postgres" => config_of("ARUMU_TEST_PG"),
        _ => {
            let path =
                std::env::temp_dir().join(format!("arumu-limits-{}.sqlite", std::process::id()));
            Some(ConnectionConfig {
                file_path: path.to_string_lossy().into_owned(),
                ..Default::default()
            })
        }
    }
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_limits() {
    let config = config_for_failure("sqlite");
    limits(
        "sqlite",
        config,
        "CREATE TEMP TABLE marked AS SELECT 41 AS x",
        "SELECT x FROM marked",
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mysql_limits() {
    let Some(config) = config_of("ARUMU_TEST_MYSQL") else {
        eprintln!("skipped: ARUMU_TEST_MYSQL is not set");
        return;
    };
    limits(
        "mysql",
        config,
        "SET @arumu_mark = 41",
        "SELECT @arumu_mark",
        "SELECT SLEEP(10)",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_limits() {
    let Some(config) = config_of("ARUMU_TEST_PG") else {
        eprintln!("skipped: ARUMU_TEST_PG is not set");
        return;
    };
    limits(
        "postgres",
        config,
        "SET arumu.mark = '41'",
        "SELECT current_setting('arumu.mark')",
        "SELECT pg_sleep(10)",
    )
    .await;
}

/// Connecting through a Unix socket, named as a path in place of the host.
async fn through_a_socket(engine: &str, variable: &str) {
    let Some(config) = config_of(variable) else {
        eprintln!("skipped: {variable} is not set");
        return;
    };
    assert!(config.host.starts_with('/'), "{}", config.host);
    let driver = connect(engine, config).await.unwrap();
    assert_eq!(first_cell(&driver, "SELECT 1 + 1").await.unwrap(), "2");
    assert!(!driver.databases().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn mysql_through_a_socket() {
    through_a_socket("mysql", "ARUMU_TEST_MYSQL_SOCKET").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_through_a_socket() {
    through_a_socket("postgres", "ARUMU_TEST_PG_SOCKET").await;
}

/// An encrypted connection, as far as the server can tell, and the checks it makes.
async fn encrypted(engine: &str, variable: &str) {
    let (Some(config), Ok(ca)) = (config_of(variable), std::env::var("ARUMU_TEST_TLS_CA")) else {
        eprintln!("skipped: {variable} or ARUMU_TEST_TLS_CA is not set");
        return;
    };
    let ask = if engine == "mysql" {
        "SELECT IF(VARIABLE_VALUE = '', 'no', 'yes') FROM information_schema.SESSION_STATUS \
         WHERE VARIABLE_NAME = 'SSL_CIPHER'"
    } else {
        "SELECT CASE WHEN ssl THEN 'yes' ELSE 'no' END FROM pg_stat_ssl WHERE pid = pg_backend_pid()"
    };
    let with = |ssl, ca: &str| ConnectionConfig {
        ssl,
        ssl_ca: ca.into(),
        ..config.clone()
    };

    // Not asked for: PostgreSQL may still go over TLS if the server offers it, MySQL does not.
    let plain = connect(engine, with(SslMode::Off, "")).await.unwrap();
    if engine == "mysql" {
        assert_eq!(first_cell(&plain, ask).await.unwrap(), "no");
    }
    // Encrypted, whoever the server is.
    let driver = connect(engine, with(SslMode::Encrypted, "")).await.unwrap();
    assert_eq!(first_cell(&driver, ask).await.unwrap(), "yes");
    // Verified against the certificate of the test server.
    let driver = connect(engine, with(SslMode::Verified, &ca)).await.unwrap();
    assert_eq!(first_cell(&driver, ask).await.unwrap(), "yes");
    // A self-signed certificate nobody trusts does not pass, and neither does a missing file.
    assert!(connect(engine, with(SslMode::Verified, "")).await.is_err());
    assert!(
        connect(engine, with(SslMode::Verified, "/nonexistent.pem"))
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn mysql_encrypted() {
    encrypted("mysql", "ARUMU_TEST_MYSQL").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_encrypted() {
    encrypted("postgres", "ARUMU_TEST_PG").await;
}

/// Compression changes nothing for the person using the connection.
#[tokio::test(flavor = "multi_thread")]
async fn mysql_compressed() {
    let Some(config) = config_of("ARUMU_TEST_MYSQL") else {
        eprintln!("skipped: ARUMU_TEST_MYSQL is not set");
        return;
    };
    let driver = connect(
        "mysql",
        ConnectionConfig {
            compress: true,
            ..config
        },
    )
    .await
    .unwrap();
    assert_eq!(
        first_cell(&driver, "SELECT REPEAT('ab', 5000) = REPEAT('ab', 5000)")
            .await
            .unwrap(),
        "1"
    );
    let on = "SELECT VARIABLE_VALUE FROM information_schema.SESSION_STATUS \
              WHERE VARIABLE_NAME = 'COMPRESSION'";
    assert_eq!(first_cell(&driver, on).await.unwrap(), "ON");
    // Asked for nothing, the connection is not compressed.
    let plain = connect("mysql", config_of("ARUMU_TEST_MYSQL").unwrap())
        .await
        .unwrap();
    assert_eq!(first_cell(&plain, on).await.unwrap(), "OFF");
}

/// Reaching a server by way of an SSH server, which here is the machine itself.
async fn through_ssh(engine: &str, variable: &str) {
    let (Some(config), Ok(ssh)) = (config_of(variable), std::env::var("ARUMU_TEST_SSH")) else {
        eprintln!("skipped: {variable} or ARUMU_TEST_SSH is not set");
        return;
    };
    let [host, port, user, key]: [&str; 4] =
        ssh.splitn(4, ':').collect::<Vec<_>>().try_into().unwrap();
    let known = std::env::temp_dir().join(format!("arumu-known-{}-{engine}", std::process::id()));
    let _ = std::fs::remove_file(&known);
    let through = ConnectionConfig {
        ssh_host: host.into(),
        ssh_port: port.parse().unwrap(),
        ssh_user: user.into(),
        ssh_key: key.into(),
        ssh_known_hosts: known.to_string_lossy().into_owned(),
        connect_timeout: 5,
        ..config.clone()
    };
    let driver = connect(engine, through.clone()).await.unwrap();
    assert_eq!(first_cell(&driver, "SELECT 1 + 1").await.unwrap(), "2");
    assert!(!driver.databases().await.unwrap().is_empty());
    // The host key was learned the first time.
    assert!(
        std::fs::read_to_string(&known)
            .unwrap()
            .contains("ssh-ed25519")
    );

    // Another key than the one the server knows is refused, said in the error.
    let wrong = ConnectionConfig {
        ssh_key: format!("{key}.pub"),
        ..through.clone()
    };
    let error = connect(engine, wrong)
        .await
        .err()
        .expect("a refused key")
        .to_string();
    assert!(error.starts_with("connection failed: ssh:"), "{error}");
    // So is a port where there is no SSH server.
    let nowhere = ConnectionConfig {
        ssh_port: 1,
        ..through
    };
    assert!(connect(engine, nowhere).await.is_err());
    let _ = std::fs::remove_file(&known);
}

#[tokio::test(flavor = "multi_thread")]
async fn mysql_through_ssh() {
    through_ssh("mysql", "ARUMU_TEST_MYSQL").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_through_ssh() {
    through_ssh("postgres", "ARUMU_TEST_PG").await;
}

/// A routine written the way a MySQL script writes one, with DELIMITER, runs and is listed.
#[tokio::test(flavor = "multi_thread")]
async fn mysql_runs_a_script_with_a_delimiter() {
    let Some(driver) = server("mysql", "ARUMU_TEST_MYSQL").await else {
        eprintln!("skipped: ARUMU_TEST_MYSQL is not set");
        return;
    };
    let db = "arumu_objects_delimiter";
    let _ = run(&driver, None, vec![driver.drop_database_sql(db).unwrap()]).await;
    run(
        &driver,
        None,
        vec![driver.create_database_sql(db, None, None).unwrap()],
    )
    .await
    .unwrap();
    let script = "DELIMITER //\n\
        CREATE PROCEDURE answer() BEGIN\n  SELECT 40;\n  SELECT 2;\nEND//\n\
        DELIMITER ;\n\
        CREATE TABLE t (id INT);\n";
    let statements: Vec<String> = sql::split_statements(script, driver.syntax())
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(statements.len(), 2, "{statements:?}");
    run(&driver, Some(db), statements).await.unwrap();
    let objects = driver.objects(db).await.unwrap();
    assert!(
        objects
            .iter()
            .any(|o| o.kind == ObjectKind::Procedure && o.name == "answer"),
        "{objects:?}"
    );
    let called = driver
        .execute(Some(db), &["CALL answer()".to_owned()], &Default::default())
        .await
        .unwrap();
    assert!(called[0].outcome.is_ok(), "{:?}", called[0].outcome);
    run(&driver, None, vec![driver.drop_database_sql(db).unwrap()])
        .await
        .unwrap();
}
