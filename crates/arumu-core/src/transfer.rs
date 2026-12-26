//! CSV import and CSV/SQL export.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{CancelHandle, Connection, Dialect, Driver, Error, Result, TableQuery, Value};

/// Rows read from a table at a time when it is written out.
pub const EXPORT_PAGE: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Sql,
}

pub fn csv_field(value: &Value) -> String {
    let text = match value {
        Value::Null => return String::new(),
        Value::Text(text) => text.to_string(),
        Value::Binary(bytes) => format!("0x{}", hex(bytes)),
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn sql_literal<D: Dialect + ?Sized>(dialect: &D, value: &Value) -> String {
    match value {
        Value::Null => "NULL".into(),
        Value::Text(text) => dialect.escape_literal(text),
        Value::Binary(bytes) => dialect.binary_literal(bytes),
    }
}

/// Writes every row matching `query`, a page at a time, ignoring its limit and
/// offset. Returns the number of rows written.
pub async fn export<D: Driver + ?Sized>(
    driver: &D,
    mut query: TableQuery,
    format: ExportFormat,
    out: &mut (impl Write + Send),
) -> Result<u64> {
    (query.limit, query.offset) = (EXPORT_PAGE, 0);
    let table = driver.escape_identifier(&query.table);
    loop {
        let page = driver.table_data(&query).await?;
        let columns = &page.data.columns;
        if query.offset == 0 && format == ExportFormat::Csv {
            let header: Vec<String> = columns
                .iter()
                .map(|c| csv_field(&Value::text(c.as_str())))
                .collect();
            writeln!(out, "{}", header.join(","))?;
        }
        let names: Vec<String> = columns
            .iter()
            .map(|c| driver.escape_identifier(c))
            .collect();
        for row in &page.data.rows {
            match format {
                ExportFormat::Csv => {
                    let fields: Vec<String> = row.iter().map(csv_field).collect();
                    writeln!(out, "{}", fields.join(","))?;
                }
                ExportFormat::Sql => {
                    let values: Vec<String> = row.iter().map(|v| sql_literal(driver, v)).collect();
                    writeln!(
                        out,
                        "INSERT INTO {table} ({}) VALUES ({});",
                        names.join(", "),
                        values.join(", ")
                    )?;
                }
            }
        }
        let read = page.data.rows.len() as u64;
        query.offset += read;
        if read == 0 || query.offset >= page.total {
            out.flush()?;
            return Ok(query.offset);
        }
    }
}

/// What a dump of a database holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DumpOptions {
    /// The `CREATE` statement of each table.
    pub structure: bool,
    /// The rows, as `INSERT` statements.
    pub data: bool,
    /// `DROP TABLE IF EXISTS` before each `CREATE`.
    pub drop: bool,
    /// `CREATE DATABASE IF NOT EXISTS` and `USE`, where the engine has databases to switch to.
    pub create_database: bool,
    /// How many rows one `INSERT` carries.
    pub rows_per_insert: usize,
}

impl Default for DumpOptions {
    fn default() -> Self {
        DumpOptions {
            structure: true,
            data: true,
            drop: true,
            create_database: false,
            rows_per_insert: DUMP_BATCH,
        }
    }
}

/// How many rows one `INSERT` of a dump carries, unless told otherwise.
pub const DUMP_BATCH: usize = 100;

/// Writes `tables` of `database` as a script that makes them again, and returns the number of
/// rows written. `finished` counts the tables done, for a progress bar.
pub async fn dump<D: Driver + ?Sized>(
    driver: &D,
    database: &str,
    tables: &[String],
    options: DumpOptions,
    finished: &AtomicUsize,
    out: &mut (impl Write + Send),
) -> Result<u64> {
    let mysql = driver.syntax() == crate::sql::Syntax::MySql;
    writeln!(out, "-- Arumu dump of {database}")?;
    writeln!(
        out,
        "-- {}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    )?;
    writeln!(out)?;
    if mysql {
        writeln!(out, "SET NAMES utf8mb4;\nSET FOREIGN_KEY_CHECKS = 0;\n")?;
    }
    if options.create_database && mysql {
        let name = driver.escape_identifier(database);
        writeln!(out, "CREATE DATABASE IF NOT EXISTS {name};\nUSE {name};\n")?;
    }
    let mut rows = 0;
    for table in tables {
        let name = driver.escape_identifier(table);
        writeln!(out, "-- {table}")?;
        if options.structure {
            if options.drop {
                writeln!(out, "DROP TABLE IF EXISTS {name};")?;
            }
            let create = driver.create_statement(database, table).await?;
            let create = create.trim_end();
            writeln!(
                out,
                "{create}{}",
                if create.ends_with(';') { "" } else { ";" }
            )?;
        }
        if options.data {
            let batch = options.rows_per_insert.max(1);
            rows += dump_rows(driver, database, table, &name, batch, out).await?;
        }
        writeln!(out)?;
        finished.fetch_add(1, Ordering::Relaxed);
    }
    if mysql {
        writeln!(out, "SET FOREIGN_KEY_CHECKS = 1;")?;
    }
    out.flush()?;
    Ok(rows)
}

/// The rows of a table as `INSERT`s of `batch` rows each, a page read at a time.
async fn dump_rows<D: Driver + ?Sized>(
    driver: &D,
    database: &str,
    table: &str,
    name: &str,
    batch: usize,
    out: &mut (impl Write + Send),
) -> Result<u64> {
    let mut query = TableQuery {
        database: database.to_owned(),
        table: table.to_owned(),
        limit: EXPORT_PAGE,
        offset: 0,
        sort: Vec::new(),
        filter: String::new(),
    };
    loop {
        let page = driver.table_data(&query).await?;
        let names: Vec<String> = page
            .data
            .columns
            .iter()
            .map(|c| driver.escape_identifier(c))
            .collect();
        for batch in page.data.rows.chunks(batch) {
            let lines: Vec<String> = batch
                .iter()
                .map(|row| {
                    let values: Vec<String> = row.iter().map(|v| sql_literal(driver, v)).collect();
                    format!("({})", values.join(", "))
                })
                .collect();
            writeln!(
                out,
                "INSERT INTO {name} ({}) VALUES\n{};",
                names.join(", "),
                lines.join(",\n")
            )?;
        }
        let read = page.data.rows.len() as u64;
        query.offset += read;
        if read == 0 || query.offset >= page.total {
            return Ok(query.offset);
        }
    }
}

/// What each file holds, with its name: bytes if `binary`, otherwise text.
pub fn file_rows(paths: &[std::path::PathBuf], binary: bool) -> Result<Vec<(String, Value)>> {
    paths
        .iter()
        .map(|path| {
            let name = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let bytes = std::fs::read(path)?;
            let value = if binary {
                Value::Binary(bytes.into())
            } else {
                let text = String::from_utf8(bytes)
                    .map_err(|_| Error::Invalid(format!("{name} is not text")))?;
                Value::text(text)
            };
            Ok((name, value))
        })
        .collect()
}

/// Makes `table` of `database` again in `target_database` of `target`, which has to be the same
/// kind of server, and copies its rows when asked. Returns the number of rows copied.
pub async fn copy_table_to(
    source: &Connection,
    database: &str,
    table: &str,
    target: &Connection,
    target_database: &str,
    with_data: bool,
) -> Result<u64> {
    if source.syntax() != target.syntax() {
        return Err(Error::Invalid(
            "a table can only be copied to the same kind of server: the column types differ".into(),
        ));
    }
    let create = source.create_statement(database, table).await?;
    let statements: Vec<String> = crate::sql::split_statements(&create, source.syntax())
        .into_iter()
        .map(str::to_owned)
        .collect();
    for run in target
        .execute(Some(target_database), &statements, &CancelHandle::default())
        .await?
    {
        run.outcome?;
    }
    if !with_data {
        return Ok(0);
    }
    let mut query = TableQuery {
        database: database.to_owned(),
        table: table.to_owned(),
        limit: EXPORT_PAGE,
        offset: 0,
        sort: Vec::new(),
        filter: String::new(),
    };
    loop {
        let page = source.table_data(&query).await?;
        let read = page.data.rows.len() as u64;
        if read > 0 {
            target
                .insert_rows(target_database, table, &page.data.columns, &page.data.rows)
                .await?;
        }
        query.offset += read;
        if read == 0 || query.offset >= page.total {
            return Ok(query.offset);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CsvFile {
    pub header: Vec<String>,
    pub records: Vec<Vec<String>>,
}

pub fn parse_csv(content: &str) -> Result<CsvFile> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(content.as_bytes());
    let invalid = |e: csv::Error| Error::Invalid(e.to_string());
    let header = reader
        .headers()
        .map_err(invalid)?
        .iter()
        .map(str::to_owned)
        .collect();
    let records = reader
        .records()
        .map(|r| r.map(|r| r.iter().map(str::to_owned).collect()))
        .collect::<std::result::Result<_, _>>()
        .map_err(invalid)?;
    Ok(CsvFile { header, records })
}

impl CsvFile {
    /// The table column each CSV column feeds by default: the same name,
    /// ignoring case.
    pub fn match_columns(&self, table: &[String]) -> Vec<Option<String>> {
        self.header
            .iter()
            .map(|h| {
                table
                    .iter()
                    .find(|t| t.eq_ignore_ascii_case(h.trim()))
                    .cloned()
            })
            .collect()
    }

    /// Columns and rows to insert, given a target for each CSV column (`None`
    /// skips it). Empty fields become NULL.
    pub fn mapped(&self, targets: &[Option<String>]) -> (Vec<String>, Vec<Vec<Value>>) {
        let used: Vec<(usize, &String)> = targets
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.as_ref().map(|t| (i, t)))
            .collect();
        let rows = self
            .records
            .iter()
            .map(|record| {
                used.iter()
                    .map(|&(i, _)| match record.get(i) {
                        Some(field) if !field.is_empty() => Value::text(field.as_str()),
                        _ => Value::Null,
                    })
                    .collect()
            })
            .collect();
        (used.iter().map(|&(_, name)| name.clone()).collect(), rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_quoted_csv_and_maps_columns() {
        let file = parse_csv("\u{feff}ID,Name,x\n1,\"a,\"\"b\"\"\",z\n2,,\n").unwrap();
        let targets = file.match_columns(&["id".into(), "name".into()]);
        assert_eq!(targets, [Some("id".into()), Some("name".into()), None]);
        let (columns, rows) = file.mapped(&targets);
        assert_eq!(columns, ["id", "name"]);
        assert_eq!(rows[0], [Value::text("1"), Value::text("a,\"b\"")]);
        assert_eq!(rows[1], [Value::text("2"), Value::Null]);
        assert_eq!(csv_field(&rows[0][1]), "\"a,\"\"b\"\"\"");
    }
}
