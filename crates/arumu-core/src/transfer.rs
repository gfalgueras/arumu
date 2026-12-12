//! CSV import and CSV/SQL export.

use std::io::Write;

use crate::{Dialect, Driver, Error, Result, TableQuery, Value};

const EXPORT_PAGE: u64 = 1000;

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
