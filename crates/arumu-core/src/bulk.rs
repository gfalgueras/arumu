//! Changing the options of several tables at once.

use crate::{Connection, Result};

/// What to set on every table; `None` leaves what each table has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bulk {
    pub engine: Option<String>,
    pub collation: Option<String>,
    pub comment: Option<String>,
}

/// The statements that give each of `tables` what `bulk` asks, leaving out those that already
/// have it.
pub async fn option_statements(
    driver: &Connection,
    database: &str,
    tables: &[String],
    bulk: &Bulk,
) -> Result<Vec<String>> {
    let mut statements = Vec::new();
    for table in tables {
        let Some(old) = driver.table_options(database, table).await? else {
            continue;
        };
        let mut new = old.clone();
        if let Some(engine) = &bulk.engine {
            new.engine = Some(engine.clone());
        }
        if let Some(collation) = &bulk.collation {
            new.collation = Some(collation.clone());
        }
        if let Some(comment) = &bulk.comment {
            new.comment = Some(comment.clone());
        }
        statements.extend(crate::sql::objects::table_options(
            &**driver, database, table, &old, &new,
        )?);
    }
    Ok(statements)
}
