//! MySQL and MariaDB.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use async_trait::async_trait;
use mysql_async::consts::ColumnType;
use mysql_async::prelude::Queryable;
use mysql_async::{Column, Conn, OptsBuilder, Params, Pool, PoolConstraints, PoolOpts, Row};

use crate::sql::{Filter, build_row_edit, parse_filter};
use crate::{
    ColumnInfo, ConnectionConfig, Dialect, Driver, Error, QueryOutput, Result, RowEdit, Rows,
    SortDirection, StatementRun, TableInfo, TablePage, TableQuery, Value,
};

/// Character set number MySQL reports for raw bytes.
const BINARY_CHARSET: u16 = 63;

pub struct MySqlDriver {
    config: ConnectionConfig,
    /// One pool per selected database, so a connection never inherits another
    /// query's `USE`.
    pools: Mutex<HashMap<Option<String>, Pool>>,
}

impl MySqlDriver {
    /// Fails if the server cannot be reached or rejects the login.
    pub async fn connect(config: ConnectionConfig) -> Result<Self> {
        let driver = MySqlDriver {
            config,
            pools: Mutex::default(),
        };
        driver.conn(driver.config.database.as_deref()).await?;
        Ok(driver)
    }

    async fn conn(&self, database: Option<&str>) -> Result<Conn> {
        let pool = {
            let mut pools = self.pools.lock().unwrap_or_else(|e| e.into_inner());
            pools
                .entry(database.map(str::to_owned))
                .or_insert_with(|| self.new_pool(database))
                .clone()
        };
        Ok(pool.get_conn().await?)
    }

    fn new_pool(&self, database: Option<&str>) -> Pool {
        let c = &self.config;
        let constraints = PoolConstraints::new(0, 4).expect("0 <= 4");
        let opts = OptsBuilder::default()
            .ip_or_hostname(c.host.clone())
            .tcp_port(c.port)
            .user(Some(c.user.clone()))
            .pass(Some(c.password.clone()))
            .db_name(database)
            // The host name the user typed must not be swapped for a Unix socket.
            .prefer_socket(false)
            .pool_opts(PoolOpts::default().with_constraints(constraints));
        Pool::new(opts)
    }

    fn qualified(&self, database: &str, table: &str) -> String {
        format!(
            "{}.{}",
            self.escape_identifier(database),
            self.escape_identifier(table)
        )
    }
}

impl Dialect for MySqlDriver {
    fn escape_identifier(&self, name: &str) -> String {
        format!("`{}`", name.replace('`', "``"))
    }

    fn escape_literal(&self, value: &str) -> String {
        format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
    }

    fn placeholder(&self, _index: usize) -> String {
        "?".into()
    }
}

#[async_trait]
impl Driver for MySqlDriver {
    async fn databases(&self) -> Result<Vec<String>> {
        let rows: Vec<Row> = self.conn(None).await?.query("SHOW DATABASES").await?;
        Ok(rows
            .into_iter()
            .map(|r| string(&mut r.unwrap().into_iter()))
            .collect())
    }

    async fn tables(&self, database: &str) -> Result<Vec<TableInfo>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT TABLE_NAME, COALESCE(DATA_LENGTH, 0) + COALESCE(INDEX_LENGTH, 0) \
                 FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME",
                (database,),
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let mut v = r.unwrap().into_iter();
                let name = string(&mut v);
                let size_bytes = string(&mut v).parse().unwrap_or(0);
                TableInfo { name, size_bytes }
            })
            .collect())
    }

    async fn columns(&self, database: &str, table: &str) -> Result<Vec<ColumnInfo>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_KEY, COLUMN_DEFAULT, EXTRA \
                 FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? \
                 ORDER BY ORDINAL_POSITION",
                (database, table),
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let mut v = r.unwrap().into_iter();
                ColumnInfo {
                    name: string(&mut v),
                    column_type: string(&mut v),
                    nullable: string(&mut v) == "YES",
                    primary_key: string(&mut v) == "PRI",
                    default: optional_string(&mut v),
                    extra: string(&mut v),
                }
            })
            .collect())
    }

    async fn table_data(&self, query: &TableQuery) -> Result<TablePage> {
        let table = self.qualified(&query.database, &query.table);
        let mut params: Vec<mysql_async::Value> = Vec::new();
        let filter = match parse_filter(&query.filter) {
            Filter::None => String::new(),
            Filter::Raw(condition) => format!(" WHERE {condition}"),
            Filter::Search(term) => {
                let columns = self.columns(&query.database, &query.table).await?;
                let pattern = format!("%{term}%");
                let clauses: Vec<String> = columns
                    .iter()
                    .map(|c| {
                        params.push(pattern.as_str().into());
                        format!("{} LIKE ?", self.escape_identifier(&c.name))
                    })
                    .collect();
                format!(" WHERE {}", clauses.join(" OR "))
            }
        };
        let order = if query.sort.is_empty() {
            String::new()
        } else {
            let keys: Vec<String> = query
                .sort
                .iter()
                .map(|s| {
                    let direction = match s.direction {
                        SortDirection::Ascending => "ASC",
                        SortDirection::Descending => "DESC",
                    };
                    format!("{} {direction}", self.escape_identifier(&s.column))
                })
                .collect();
            format!(" ORDER BY {}", keys.join(", "))
        };
        let select = format!(
            "SELECT * FROM {table}{filter}{order} LIMIT {} OFFSET {}",
            query.limit.max(1),
            query.offset
        );
        let count = format!("SELECT COUNT(*) FROM {table}{filter}");

        let params = if params.is_empty() {
            Params::Empty
        } else {
            Params::Positional(params)
        };
        let (select_params, count_params) = (params.clone(), params);
        let data = async {
            let mut conn = self.conn(None).await?;
            let mut result = conn.exec_iter(select, select_params).await?;
            let columns = result.columns();
            let rows: Vec<Row> = result.collect().await?;
            Ok::<_, Error>(to_rows(columns.as_deref().unwrap_or(&[]), rows))
        };
        let total = async {
            let mut conn = self.conn(None).await?;
            let total: Option<u64> = conn.exec_first(count, count_params).await?;
            Ok::<_, Error>(total.unwrap_or(0))
        };
        let (data, total) = tokio::try_join!(data, total)?;
        Ok(TablePage { data, total })
    }

    async fn execute(
        &self,
        database: Option<&str>,
        statements: &[String],
    ) -> Result<Vec<StatementRun>> {
        let mut conn = self.conn(database).await?;
        let mut runs = Vec::new();
        for sql in statements {
            let started = Instant::now();
            let mut outputs = Vec::new();
            let outcome = run(&mut conn, sql, &mut outputs).await.map(|()| outputs);
            let failed = outcome.is_err();
            runs.push(StatementRun {
                duration: started.elapsed(),
                outcome,
            });
            if failed {
                break;
            }
        }
        Ok(runs)
    }

    async fn apply_row_edit(&self, database: &str, table: &str, edit: &RowEdit) -> Result<u64> {
        let built = build_row_edit(self, &self.qualified(database, table), edit)?;
        let params: Vec<mysql_async::Value> = built
            .params
            .into_iter()
            .map(|v| match v {
                Value::Null => mysql_async::Value::NULL,
                Value::Text(s) => mysql_async::Value::Bytes(s.into_boxed_bytes().into_vec()),
                Value::Binary(b) => mysql_async::Value::Bytes(b.into_vec()),
            })
            .collect();
        let mut conn = self.conn(None).await?;
        let params = if params.is_empty() {
            Params::Empty
        } else {
            Params::Positional(params)
        };
        let result = conn.exec_iter(built.sql, params).await?;
        let affected = result.affected_rows();
        result.drop_result().await?;
        Ok(affected)
    }

    fn preview_row_edit(&self, database: &str, table: &str, edit: &RowEdit) -> Result<String> {
        Ok(build_row_edit(self, &self.qualified(database, table), edit)?.display)
    }

    async fn close(&self) {
        let pools: Vec<Pool> = {
            let mut pools = self.pools.lock().unwrap_or_else(|e| e.into_inner());
            pools.drain().map(|(_, p)| p).collect()
        };
        for pool in pools {
            // Nothing useful to do if a discarded connection fails to close.
            let _ = pool.disconnect().await;
        }
    }
}

/// Uses the text protocol: the prepared-statement one rejects `USE`,
/// transaction control and others a user may well type.
async fn run(conn: &mut Conn, sql: &str, outputs: &mut Vec<QueryOutput>) -> Result<()> {
    let mut result = conn.query_iter(sql).await?;
    // A statement without a result set already reports `is_empty()`, so the
    // first set is read before asking.
    loop {
        match result.columns() {
            Some(columns) if !columns.is_empty() => {
                let rows: Vec<Row> = result.collect().await?;
                outputs.push(QueryOutput::Rows(to_rows(&columns, rows)));
            }
            _ => {
                outputs.push(QueryOutput::Done {
                    affected_rows: result.affected_rows(),
                    last_insert_id: result.last_insert_id(),
                });
                result.collect::<Row>().await?;
            }
        }
        if result.is_empty() {
            break;
        }
    }
    result.drop_result().await?;
    Ok(())
}

fn is_binary(column: &Column) -> bool {
    use ColumnType::*;
    let bytes_type = matches!(
        column.column_type(),
        MYSQL_TYPE_TINY_BLOB
            | MYSQL_TYPE_MEDIUM_BLOB
            | MYSQL_TYPE_LONG_BLOB
            | MYSQL_TYPE_BLOB
            | MYSQL_TYPE_STRING
            | MYSQL_TYPE_VAR_STRING
            | MYSQL_TYPE_VARCHAR
            | MYSQL_TYPE_GEOMETRY
            | MYSQL_TYPE_BIT
    );
    // Numbers and dates also report the binary charset, hence the type check.
    bytes_type && column.character_set() == BINARY_CHARSET
}

fn to_rows(columns: &[Column], rows: Vec<Row>) -> Rows {
    let binary: Vec<bool> = columns.iter().map(is_binary).collect();
    Rows {
        columns: columns.iter().map(|c| c.name_str().into_owned()).collect(),
        rows: rows
            .into_iter()
            .map(|row| {
                row.unwrap()
                    .into_iter()
                    .zip(&binary)
                    .map(|(value, &binary)| to_value(value, binary))
                    .collect()
            })
            .collect(),
    }
}

/// Handles both the text protocol (everything is bytes) and the binary one.
fn to_value(value: mysql_async::Value, binary: bool) -> Value {
    use mysql_async::Value as V;
    match value {
        V::NULL => Value::Null,
        V::Bytes(b) if binary => Value::Binary(b.into()),
        V::Bytes(b) => Value::text(String::from_utf8_lossy(&b)),
        V::Int(n) => Value::text(n.to_string()),
        V::UInt(n) => Value::text(n.to_string()),
        V::Float(n) => Value::text(n.to_string()),
        V::Double(n) => Value::text(n.to_string()),
        V::Date(y, mo, d, h, mi, s, us) => {
            let mut out = format!("{y:04}-{mo:02}-{d:02}");
            if (h, mi, s, us) != (0, 0, 0, 0) {
                out += &format!(" {h:02}:{mi:02}:{s:02}");
                if us != 0 {
                    out += &format!(".{us:06}");
                }
            }
            Value::text(out)
        }
        V::Time(negative, days, h, mi, s, us) => {
            let sign = if negative { "-" } else { "" };
            let hours = days * 24 + u32::from(h);
            let mut out = format!("{sign}{hours:02}:{mi:02}:{s:02}");
            if us != 0 {
                out += &format!(".{us:06}");
            }
            Value::text(out)
        }
    }
}

/// Metadata columns may arrive as binary strings, so decode them regardless.
fn optional_string(values: &mut impl Iterator<Item = mysql_async::Value>) -> Option<String> {
    match values.next().map(|v| to_value(v, false)) {
        Some(Value::Text(s)) => Some(s.into()),
        _ => None,
    }
}

fn string(values: &mut impl Iterator<Item = mysql_async::Value>) -> String {
    optional_string(values).unwrap_or_default()
}
