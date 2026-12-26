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
    std::fs::remove_file(path).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_databases() {
    let Some(driver) = server("postgres", "ARUMU_TEST_PG").await else {
        eprintln!("skipped: ARUMU_TEST_PG is not set");
        return;
    };
    databases(&driver).await;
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
