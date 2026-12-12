//! Runs against a real MySQL or MariaDB server, and is skipped without one:
//! `ARUMU_TEST_MYSQL=host:port:user:password cargo test -p arumu-core`.

use arumu_core::mysql::MySqlDriver;
use arumu_core::*;

async fn driver() -> Option<MySqlDriver> {
    let spec = std::env::var("ARUMU_TEST_MYSQL").ok()?;
    let mut parts = spec.splitn(4, ':');
    let config = ConnectionConfig {
        host: parts.next()?.into(),
        port: parts.next()?.parse().ok()?,
        user: parts.next()?.into(),
        password: parts.next()?.into(),
        database: None,
    };
    Some(MySqlDriver::connect(config).await.expect("test server"))
}

async fn one(driver: &MySqlDriver, database: Option<&str>, sql: &str) -> Result<Vec<QueryOutput>> {
    let mut runs = driver.execute(database, &[sql.to_owned()]).await?;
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
    let runs = driver.execute(Some(db), &script).await.unwrap();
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
