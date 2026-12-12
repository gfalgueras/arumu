//! Timings against the test server, run by hand:
//! `scripts/dev test --release --test bench -- --ignored --nocapture`,
//! then look for `bench:` in `.dev/last.log`.

use std::time::Instant;

use arumu_core::*;

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn large_results() {
    let Ok(spec) = std::env::var("ARUMU_TEST_MYSQL") else {
        return;
    };
    let [host, port, user, password]: [&str; 4] =
        spec.splitn(4, ':').collect::<Vec<_>>().try_into().unwrap();
    let config = ConnectionConfig {
        host: host.into(),
        port: port.parse().unwrap(),
        user: user.into(),
        password: password.into(),
        ..Default::default()
    };
    let started = Instant::now();
    let driver = connect("mysql", config).await.unwrap();
    println!("bench: connect {:?}", started.elapsed());

    let run = async |database: Option<&str>, sql: &str| {
        let started = Instant::now();
        let runs = driver
            .execute(database, &[sql.to_owned()], &CancelHandle::default())
            .await
            .unwrap();
        runs[0].outcome.as_ref().unwrap();
        started.elapsed()
    };
    run(None, "DROP DATABASE IF EXISTS arumu_bench").await;
    run(None, "CREATE DATABASE arumu_bench").await;
    let db = Some("arumu_bench");
    run(
        db,
        "CREATE TABLE arumu_bench.t (id INT PRIMARY KEY, a VARCHAR(40), b INT, c DATETIME) \
         SELECT seq AS id, CONCAT('name ', seq) AS a, seq % 97 AS b, NOW() AS c \
         FROM seq_1_to_200000",
    )
    .await;
    for rows in [500, 10_000, 200_000] {
        let sql = format!("SELECT * FROM arumu_bench.t LIMIT {rows}");
        println!(
            "bench: query {rows} rows of 4 columns {:?}",
            run(db, &sql).await
        );
    }
    let page = TableQuery {
        database: "arumu_bench".into(),
        table: "t".into(),
        limit: 500,
        offset: 100_000,
        sort: Vec::new(),
        filter: String::new(),
    };
    let started = Instant::now();
    driver.table_data(&page).await.unwrap();
    println!("bench: table page at 100000 {:?}", started.elapsed());
    run(None, "DROP DATABASE arumu_bench").await;
}
