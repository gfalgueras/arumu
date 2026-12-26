//! Looking for a piece of text in every table of a database.

use crate::sql::Syntax;
use crate::{CancelHandle, Connection, Error, QueryOutput, Result, Value};

/// A column that holds the text, and in how many rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub table: String,
    pub column: String,
    pub rows: u64,
}

/// Types whose bytes are not text: to look in, or to show as such.
pub fn is_binary(column_type: &str) -> bool {
    let kind = column_type.to_ascii_lowercase();
    [
        "blob",
        "binary",
        "bytea",
        "geometry",
        "point",
        "polygon",
        "linestring",
    ]
    .iter()
    .any(|word| kind.contains(word))
}

/// The condition that `column` holds `needle`, ignoring case, in the engine's own words.
fn holds(driver: &Connection, column: &str, needle: &str) -> String {
    let column = driver.escape_identifier(column);
    let needle = driver.escape_literal(needle);
    match driver.syntax() {
        Syntax::MySql => format!("LOCATE({needle}, CAST({column} AS CHAR)) > 0"),
        Syntax::Postgres => {
            format!("strpos(lower(CAST({column} AS TEXT)), lower({needle})) > 0")
        }
        Syntax::Sqlite => format!("instr(lower(CAST({column} AS TEXT)), lower({needle})) > 0"),
    }
}

/// Every column of every table of `database` that holds `needle`, with the rows that do.
/// `progress` is told the table about to be read.
pub async fn find_text(
    driver: &Connection,
    database: &str,
    needle: &str,
    progress: impl Fn(&str),
) -> Result<Vec<Hit>> {
    if needle.is_empty() {
        return Err(Error::Invalid("nothing to look for".into()));
    }
    let mut hits = Vec::new();
    for table in driver.tables(database).await? {
        progress(&table.name);
        let columns: Vec<String> = driver
            .columns(database, &table.name)
            .await?
            .into_iter()
            .filter(|c| !is_binary(&c.column_type))
            .map(|c| c.name)
            .collect();
        if columns.is_empty() {
            continue;
        }
        // One pass over the table counts the rows of every column.
        let counts: Vec<String> = columns
            .iter()
            .map(|c| {
                format!(
                    "COALESCE(SUM(CASE WHEN {} THEN 1 ELSE 0 END), 0)",
                    holds(driver, c, needle)
                )
            })
            .collect();
        let sql = format!(
            "SELECT {} FROM {}",
            counts.join(", "),
            driver.escape_identifier(&table.name)
        );
        let runs = driver
            .execute(Some(database), &[sql], &CancelHandle::default())
            .await?;
        let Some(run) = runs.into_iter().next() else {
            continue;
        };
        // A table that cannot be read (a view over something gone) is left out.
        let Ok(outputs) = run.outcome else { continue };
        let Some(QueryOutput::Rows(rows)) = outputs.into_iter().next() else {
            continue;
        };
        let Some(row) = rows.rows.first() else {
            continue;
        };
        for (column, count) in columns.iter().zip(row) {
            let rows = match count {
                Value::Text(text) => text.parse::<f64>().map_or(0, |n| n as u64),
                _ => 0,
            };
            if rows > 0 {
                hits.push(Hit {
                    table: table.name.clone(),
                    column: column.clone(),
                    rows,
                });
            }
        }
    }
    Ok(hits)
}
