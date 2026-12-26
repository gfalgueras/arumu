//! Runs against a real MySQL or MariaDB server, and is skipped without one:
//! `ARUMU_TEST_MYSQL=host:port:user:password cargo test -p arumu-core`.

use arumu_core::mysql::MySqlDriver;
use arumu_core::*;

async fn driver() -> Option<MySqlDriver> {
    let spec = std::env::var("ARUMU_TEST_MYSQL").ok()?;
    let mut parts = spec.splitn(4, ':');
    let config = ConnectionConfig {
        file_path: String::new(),
        host: parts.next()?.into(),
        port: parts.next()?.parse().ok()?,
        user: parts.next()?.into(),
        password: parts.next()?.into(),
        database: None,
        ..Default::default()
    };
    Some(MySqlDriver::connect(config).await.expect("test server"))
}

async fn one(driver: &MySqlDriver, database: Option<&str>, sql: &str) -> Result<Vec<QueryOutput>> {
    let mut runs = driver
        .execute(database, &[sql.to_owned()], &CancelHandle::default())
        .await?;
    runs.remove(0).outcome
}

#[tokio::test]
async fn browse_query_and_edit() {
    let Some(driver) = driver().await else {
        eprintln!("skipped: ARUMU_TEST_MYSQL is not set");
        return;
    };
    let db = "arumu_core_test";
    for sql in [
        "DROP DATABASE IF EXISTS arumu_core_test",
        "CREATE DATABASE arumu_core_test",
    ] {
        one(&driver, None, sql).await.unwrap();
    }
    one(
        &driver,
        Some(db),
        "CREATE TABLE `od``d` (id INT UNSIGNED AUTO_INCREMENT PRIMARY KEY, name VARCHAR(50), \
             born DATE, price DECIMAL(10,2), raw VARBINARY(4), seen DATETIME)",
    )
    .await
    .unwrap();

    let inserted = one(
            &driver,
            Some(db),
            "INSERT INTO `od``d` (name, born, price, raw, seen) VALUES \
             ('ana', '2000-01-02', 1.50, X'00FF', '2020-05-06 00:00:00'), (NULL, NULL, NULL, NULL, NULL)",
        )
        .await
        .unwrap();
    assert!(matches!(
        inserted[..],
        [QueryOutput::Done {
            affected_rows: 2,
            ..
        }]
    ));

    assert!(driver.databases().await.unwrap().iter().any(|d| d == db));
    assert_eq!(driver.tables(db).await.unwrap()[0].name, "od`d");
    let columns = driver.columns(db, "od`d").await.unwrap();
    assert!(columns[0].primary_key && !columns[0].nullable);
    assert_eq!(columns[1].column_type, "varchar(50)");

    let mut query = TableQuery {
        database: db.into(),
        table: "od`d".into(),
        limit: 1,
        offset: 0,
        sort: vec![Sort {
            column: "id".into(),
            direction: SortDirection::Descending,
        }],
        filter: String::new(),
    };
    let page = driver.table_data(&query).await.unwrap();
    assert_eq!((page.total, page.data.rows.len()), (2, 1));
    assert_eq!(page.data.rows[0][1], Value::Null);

    // Free-text search goes through the binary protocol.
    query.filter = "an".into();
    let page = driver.table_data(&query).await.unwrap();
    assert_eq!(page.total, 1);
    let expected = [
        Value::text("1"),
        Value::text("ana"),
        Value::text("2000-01-02"),
        Value::text("1.50"),
        Value::Binary([0x00, 0xFF].into()),
    ];
    assert_eq!(page.data.rows[0][..5], expected);

    // The same values over the text protocol.
    let outputs = one(&driver, Some(db), "SELECT * FROM `od``d` WHERE id = 1")
        .await
        .unwrap();
    let [QueryOutput::Rows(rows)] = &outputs[..] else {
        panic!("{outputs:?}")
    };
    assert_eq!(rows.rows[0][..5], expected);

    query.filter = "id >= 1".into();
    assert_eq!(driver.table_data(&query).await.unwrap().total, 2);

    let key = vec![("id".to_owned(), Value::text("2"))];
    let update = RowEdit::Update {
        key: key.clone(),
        column: "name".into(),
        value: CellValue::Value(Value::text("o'brien\\")),
    };
    assert_eq!(driver.apply_row_edit(db, "od`d", &update).await.unwrap(), 1);
    let insert = RowEdit::Insert {
        values: vec![("seen".into(), CellValue::Expr("NOW()".into()))],
    };
    assert_eq!(driver.apply_row_edit(db, "od`d", &insert).await.unwrap(), 1);
    assert_eq!(
        driver
            .apply_row_edit(db, "od`d", &RowEdit::Delete { key })
            .await
            .unwrap(),
        1
    );
    let keyless = RowEdit::Delete { key: Vec::new() };
    assert!(driver.apply_row_edit(db, "od`d", &keyless).await.is_err());

    // An empty result still reports its columns.
    let empty = one(&driver, Some(db), "SELECT name FROM `od``d` WHERE 0")
        .await
        .unwrap();
    assert!(
        matches!(&empty[..], [QueryOutput::Rows(r)] if r.columns == ["name"] && r.rows.is_empty())
    );
    assert!(matches!(
        one(&driver, Some(db), "SELECT nope").await,
        Err(Error::Server { code: 1054, .. })
    ));

    // One connection per script: session state carries over, and a failure
    // stops it, keeping what already ran.
    let script = ["SET @x = 41", "SELECT @x + 1", "SELECT nope", "SELECT 2"].map(String::from);
    let runs = driver
        .execute(Some(db), &script, &CancelHandle::default())
        .await
        .unwrap();
    assert_eq!(runs.len(), 3);
    let second = runs[1].outcome.as_ref().unwrap();
    assert!(matches!(&second[..], [QueryOutput::Rows(r)] if r.rows[0][0] == Value::text("42")));
    assert!(matches!(runs[2].outcome, Err(Error::Server { .. })));

    // Several result sets from one statement.
    one(
        &driver,
        Some(db),
        "CREATE PROCEDURE two() BEGIN SELECT 1; SELECT 2; END",
    )
    .await
    .unwrap();
    let sets = one(&driver, Some(db), "CALL two()").await.unwrap();
    assert_eq!(
        sets.iter()
            .filter(|o| matches!(o, QueryOutput::Rows(_)))
            .count(),
        2
    );

    one(&driver, None, "DROP DATABASE arumu_core_test")
        .await
        .unwrap();
    driver.close().await;
}

/// Applies a change the way the application does, and returns the columns.
async fn change(driver: &MySqlDriver, db: &str, change: SchemaChange) -> Vec<ColumnInfo> {
    let statements = driver.schema_change_sql(db, "child", &change).unwrap();
    for sql in statements {
        one(driver, Some(db), &sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    driver.columns(db, "child").await.unwrap()
}

#[tokio::test]
async fn structure_import_export_and_server() {
    let Some(driver) = driver().await else {
        return;
    };
    let db = "arumu_admin_test";
    assert!(driver.supports_unsigned());
    let types: Vec<&str> = driver
        .column_types()
        .iter()
        .flat_map(|family| family.types.iter().copied())
        .collect();
    assert!(
        types.contains(&"INT") && types.contains(&"VARCHAR"),
        "{types:?}"
    );
    for sql in [
        "DROP DATABASE IF EXISTS arumu_admin_test",
        "CREATE DATABASE arumu_admin_test",
        "CREATE TABLE arumu_admin_test.parent (id INT PRIMARY KEY)",
        "CREATE TABLE arumu_admin_test.child (id INT AUTO_INCREMENT PRIMARY KEY, \
         parent_id INT, note VARCHAR(20) NOT NULL DEFAULT 'a''b' COMMENT 'it''s', \
         seen TIMESTAMP NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP, \
         twice INT GENERATED ALWAYS AS (parent_id * 2) VIRTUAL)",
    ] {
        one(&driver, None, sql).await.unwrap();
    }

    // Rewriting a column with what was read must not lose any attribute.
    let before = driver.columns(db, "child").await.unwrap();
    for column in &before {
        change(
            &driver,
            db,
            SchemaChange::ModifyColumn {
                old: column.clone(),
                column: column.clone(),
                position: Position::Unchanged,
            },
        )
        .await;
    }
    assert_eq!(driver.columns(db, "child").await.unwrap(), before);

    let added = ColumnInfo {
        name: "extra".into(),
        column_type: "int unsigned".into(),
        nullable: true,
        default: Some("7".into()),
        ..Default::default()
    };
    let columns = change(
        &driver,
        db,
        SchemaChange::AddColumn {
            column: added,
            position: Position::After("id".into()),
        },
    )
    .await;
    assert_eq!(columns[1].name, "extra");
    let columns = change(&driver, db, SchemaChange::DropColumn("extra".into())).await;
    assert_eq!(columns.len(), before.len());

    let index = IndexInfo {
        name: "by_note".into(),
        columns: vec!["note".into()],
        kind: IndexKind::Unique,
        ..Default::default()
    };
    change(&driver, db, SchemaChange::AddIndex(index.clone())).await;
    let found = driver.indexes(db, "child").await.unwrap();
    let found = found
        .iter()
        .find(|i| i.name == "by_note")
        .expect("the index");
    assert_eq!((&found.columns, found.kind), (&index.columns, index.kind));
    assert_eq!(found.method, "BTREE");
    change(&driver, db, SchemaChange::DropIndex(index)).await;
    assert_eq!(
        driver.indexes(db, "child").await.unwrap()[0].kind,
        IndexKind::Primary
    );

    // An index can cover the start of a column only, and say how it is built.
    assert_eq!(driver.index_methods(), ["BTREE", "HASH"]);
    assert!(driver.supports_index_prefix());
    let prefixed = IndexInfo {
        name: "by_start".into(),
        columns: vec!["note".into()],
        lengths: vec![Some(3)],
        descending: vec![true],
        method: "BTREE".into(),
        ..Default::default()
    };
    let sql = driver
        .schema_change_sql(db, "child", &SchemaChange::AddIndex(prefixed.clone()))
        .unwrap();
    assert!(
        sql[0].contains("(`note`(3) DESC)") && sql[0].ends_with(" USING BTREE"),
        "{sql:?}"
    );
    change(&driver, db, SchemaChange::AddIndex(prefixed)).await;
    let found = driver.indexes(db, "child").await.unwrap();
    let found = found
        .iter()
        .find(|i| i.name == "by_start")
        .expect("the index");
    assert_eq!(found.lengths, [Some(3)]);
    let bad = IndexInfo {
        method: "BTREE; DROP TABLE child".into(),
        ..found.clone()
    };
    assert!(
        driver
            .schema_change_sql(db, "child", &SchemaChange::AddIndex(bad))
            .is_err()
    );
    change(&driver, db, SchemaChange::DropIndex(found.clone())).await;

    let key = ForeignKey {
        name: "to_parent".into(),
        columns: vec!["parent_id".into()],
        referenced_table: "parent".into(),
        referenced_columns: vec!["id".into()],
        on_delete: "SET NULL".into(),
        ..Default::default()
    };
    change(&driver, db, SchemaChange::AddForeignKey(key)).await;
    let keys = driver.foreign_keys(db, "child").await.unwrap();
    assert_eq!(
        (keys[0].name.as_str(), keys[0].on_delete.as_str()),
        ("to_parent", "SET NULL")
    );
    change(
        &driver,
        db,
        SchemaChange::DropForeignKey("to_parent".into()),
    )
    .await;
    assert!(driver.foreign_keys(db, "child").await.unwrap().is_empty());
    assert!(
        driver
            .create_statement(db, "child")
            .await
            .unwrap()
            .starts_with("CREATE TABLE")
    );

    // Import is all or nothing.
    let file = transfer::parse_csv("id,note\n1,x\n2,\"y,z\"\n").unwrap();
    let (names, rows) = file.mapped(&file.match_columns(&["id".into(), "note".into()]));
    assert_eq!(
        driver
            .insert_rows(db, "child", &names, &rows)
            .await
            .unwrap(),
        2
    );
    let again = [rows[0].clone(), vec![Value::text("9"), Value::text("w")]];
    assert!(
        driver
            .insert_rows(db, "child", &names, &again)
            .await
            .is_err()
    );
    let many: Vec<Vec<Value>> = (10..1500)
        .map(|i| vec![Value::text(i.to_string()), Value::text("m")])
        .collect();
    assert_eq!(
        driver
            .insert_rows(db, "child", &names, &many)
            .await
            .unwrap(),
        1490
    );

    let query = TableQuery {
        database: db.into(),
        table: "child".into(),
        limit: 1,
        offset: 0,
        sort: Vec::new(),
        filter: String::new(),
    };
    let mut csv = Vec::new();
    let written = transfer::export(
        &driver,
        query.clone(),
        transfer::ExportFormat::Csv,
        &mut csv,
    )
    .await
    .unwrap();
    assert_eq!(written, 1492);
    let csv = String::from_utf8(csv).unwrap();
    assert!(csv.starts_with("id,parent_id,note,seen,twice\n1,,x,") && csv.contains("\"y,z\""));
    let mut sql = Vec::new();
    transfer::export(&driver, query, transfer::ExportFormat::Sql, &mut sql)
        .await
        .unwrap();
    assert!(
        String::from_utf8(sql)
            .unwrap()
            .starts_with("INSERT INTO `child` (`id`,")
    );

    assert_eq!(driver.completions(db).await.unwrap()[1].0, "parent");
    assert!(!driver.processes().await.unwrap().rows.is_empty());
    let (variables, status) = driver.variables().await.unwrap();
    assert!(!variables.rows.is_empty() && !status.rows.is_empty());
    assert!(
        !driver
            .maintain(db, "child", "ANALYZE")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(driver.maintain(db, "child", "DROP").await.is_err());

    // Cancelling stops a running statement long before it would end.
    let driver = std::sync::Arc::new(driver);
    let handle = std::sync::Arc::new(CancelHandle::default());
    let running = tokio::spawn({
        let (driver, handle) = (driver.clone(), handle.clone());
        async move {
            let sql = ["SELECT SLEEP(20)".to_owned(), "SELECT 1".to_owned()];
            driver.execute(None, &sql, &handle).await.unwrap()
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    driver.cancel(&handle).await.unwrap();
    running.await.unwrap();
    assert!(started.elapsed().as_secs() < 5);
    assert!(log::lines().iter().any(|l| l.sql == "SELECT SLEEP(20)"));

    one(&driver, None, "DROP DATABASE arumu_admin_test")
        .await
        .unwrap();
}

async fn make(driver: &MySqlDriver, change: AccountChange) {
    for sql in driver.account_change_sql(&change).unwrap() {
        one(driver, None, &sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
}

#[tokio::test]
async fn accounts_and_privileges() {
    let Some(driver) = driver().await else {
        eprintln!("skipped: ARUMU_TEST_MYSQL is not set");
        return;
    };
    assert!(driver.supports_accounts());
    let db = "arumu_acc_db";
    for sql in [
        "DROP DATABASE IF EXISTS arumu_acc_db",
        "CREATE DATABASE arumu_acc_db",
        "DROP USER IF EXISTS 'arumu_probe'@'%'",
    ] {
        one(&driver, None, sql).await.unwrap();
    }
    let account = Account {
        name: "arumu_probe".into(),
        host: "%".into(),
    };
    // A password with the characters that need escaping.
    make(
        &driver,
        AccountChange::Create {
            account: account.clone(),
            password: "it's \\ ok".into(),
        },
    )
    .await;
    assert!(driver.accounts().await.unwrap().contains(&account));
    assert!(driver.privileges(&account, db).await.unwrap().is_empty());

    let grant = |scope: &str, privileges: &[&str]| AccountChange::Grant {
        account: account.clone(),
        scope: scope.into(),
        privileges: privileges.iter().map(|p| (*p).to_owned()).collect(),
    };
    make(&driver, grant(db, &["SELECT", "INSERT", "GRANT OPTION"])).await;
    assert_eq!(
        driver.privileges(&account, db).await.unwrap(),
        ["GRANT OPTION", "INSERT", "SELECT"]
    );
    make(&driver, grant("", &["PROCESS"])).await;
    assert_eq!(driver.privileges(&account, "").await.unwrap(), ["PROCESS"]);
    make(
        &driver,
        AccountChange::Revoke {
            account: account.clone(),
            scope: db.into(),
            privileges: vec!["INSERT".into()],
        },
    )
    .await;
    assert_eq!(
        driver.privileges(&account, db).await.unwrap(),
        ["GRANT OPTION", "SELECT"]
    );
    // The change a form makes from what is held to what is wanted.
    let held = driver.privileges(&account, db).await.unwrap();
    let wanted = vec!["DELETE".to_owned(), "SELECT".to_owned()];
    for change in arumu_core::accounts::privilege_changes(&account, db, &held, &wanted) {
        make(&driver, change).await;
    }
    assert_eq!(
        driver.privileges(&account, db).await.unwrap(),
        ["DELETE", "SELECT"]
    );

    make(
        &driver,
        AccountChange::Password {
            account: account.clone(),
            password: "other".into(),
        },
    )
    .await;
    assert!(
        driver
            .account_change_sql(&grant(db, &["SELECT; DROP USER x"]))
            .is_err()
    );
    // `SUPER` is for the whole server only.
    assert!(driver.account_change_sql(&grant(db, &["SUPER"])).is_err());

    make(&driver, AccountChange::Drop(account.clone())).await;
    assert!(!driver.accounts().await.unwrap().contains(&account));
    one(&driver, None, "DROP DATABASE arumu_acc_db")
        .await
        .unwrap();
}

#[tokio::test]
async fn partitions_are_listed() {
    let Some(driver) = driver().await else {
        eprintln!("skipped: ARUMU_TEST_MYSQL is not set");
        return;
    };
    let db = "arumu_part_db";
    for sql in [
        "DROP DATABASE IF EXISTS arumu_part_db",
        "CREATE DATABASE arumu_part_db",
        "CREATE TABLE arumu_part_db.sales (id INT NOT NULL, year INT NOT NULL) \
         PARTITION BY RANGE (year) (PARTITION old VALUES LESS THAN (2000), \
         PARTITION recent VALUES LESS THAN (2020), PARTITION rest VALUES LESS THAN MAXVALUE)",
        "CREATE TABLE arumu_part_db.plain (id INT)",
    ] {
        one(&driver, None, sql).await.unwrap();
    }
    let parts = driver.partitions(db, "sales").await.unwrap();
    let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["old", "recent", "rest"]);
    assert_eq!(parts[0].method, "RANGE");
    assert!(parts[0].expression.contains("year"), "{:?}", parts[0]);
    assert_eq!(parts[0].bounds, "2000");
    assert_eq!(parts[0].rows, Some(0));
    assert!(driver.partitions(db, "plain").await.unwrap().is_empty());
    one(&driver, None, "DROP DATABASE arumu_part_db")
        .await
        .unwrap();
}
