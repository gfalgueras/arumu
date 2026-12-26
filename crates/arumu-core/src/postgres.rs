//! PostgreSQL. A connection is bound to one database, so there is one per
//! database; tables are those of the `public` schema.

use std::collections::HashMap;
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::TryStreamExt;
use tokio::sync::Mutex;
use tokio_postgres::types::private::BytesMut;
use tokio_postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};
use tokio_postgres::{Client, Config, NoTls, SimpleQueryMessage};

use crate::PartitionInfo;
use crate::accounts::{Account, AccountChange, checked};
use crate::admin::{
    Cancellation, FOREIGN_KEY_RULES, TableOptions, TypeFamily, add_check_clause, first_row,
    index_columns, index_method, shares,
};
use crate::sql::{Filter, Syntax, build_row_edit, parse_filter};
use crate::{
    Admin, CancelHandle, CheckConstraint, ColumnInfo, ConnectionConfig, DbObject, Dialect, Driver,
    Error, ForeignKey, IndexInfo, IndexKind, ObjectKind, Position, QueryOutput, Result, RowEdit,
    Rows, SchemaChange, SortDirection, StatementRun, TableInfo, TablePage, TableQuery, Value, log,
};

pub(crate) const SCHEMA: &str = "public";
const DEFAULT_DATABASE: &str = "postgres";
const INSERT_PARAMETERS: usize = 1000;

pub struct PostgresDriver {
    config: ConnectionConfig,
    /// One connection per database, for everything but scripts.
    clients: Mutex<HashMap<String, Arc<Client>>>,
}

/// A value sent as text for the server to convert to the column's type.
#[derive(Debug)]
struct Untyped(Option<String>);

impl ToSql for Untyped {
    fn to_sql(
        &self,
        _: &Type,
        out: &mut BytesMut,
    ) -> std::result::Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match &self.0 {
            Some(text) => {
                out.extend_from_slice(text.as_bytes());
                Ok(IsNull::No)
            }
            None => Ok(IsNull::Yes),
        }
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

fn hex_bytes(bytes: &[u8]) -> String {
    format!("\\x{}", crate::transfer::hex(bytes))
}

fn parameter(value: &Value) -> Untyped {
    Untyped(match value {
        Value::Null => None,
        Value::Text(text) => Some(text.to_string()),
        Value::Binary(bytes) => Some(hex_bytes(bytes)),
    })
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::Text(text)) => text.to_string(),
        _ => String::new(),
    }
}

/// Runs `sql`, which may answer with several results.
async fn outputs(client: &Client, sql: &str) -> Result<Vec<QueryOutput>> {
    let mut stream = pin!(client.simple_query_raw(sql).await?);
    let mut outputs = Vec::new();
    let mut current: Option<Rows> = None;
    while let Some(message) = stream.try_next().await? {
        match message {
            SimpleQueryMessage::RowDescription(columns) => {
                current = Some(Rows {
                    columns: columns.iter().map(|c| c.name().to_owned()).collect(),
                    ..Default::default()
                });
            }
            SimpleQueryMessage::Row(row) => {
                let Some(rows) = &mut current else { continue };
                if rows.rows.len() < crate::mysql::MAX_RESULT_ROWS {
                    let values = (0..row.len())
                        .map(|i| row.get(i).map_or(Value::Null, Value::text))
                        .collect();
                    rows.rows.push(values);
                } else {
                    rows.truncated = true;
                }
            }
            SimpleQueryMessage::CommandComplete(count) => {
                outputs.push(match current.take() {
                    Some(rows) => QueryOutput::Rows(rows),
                    None => QueryOutput::Done {
                        affected_rows: count,
                        last_insert_id: None,
                    },
                });
            }
            _ => {}
        }
    }
    Ok(outputs)
}

async fn query(client: &Client, sql: &str) -> Result<Rows> {
    Ok(outputs(client, sql)
        .await?
        .into_iter()
        .find_map(|output| match output {
            QueryOutput::Rows(rows) => Some(rows),
            QueryOutput::Done { .. } => None,
        })
        .unwrap_or_default())
}

fn rule(code: &str) -> String {
    match code {
        "r" => "RESTRICT",
        "c" => "CASCADE",
        "n" => "SET NULL",
        "d" => "SET DEFAULT",
        _ => "NO ACTION",
    }
    .into()
}

impl PostgresDriver {
    /// Fails if the server cannot be reached or rejects the login.
    pub async fn connect(config: ConnectionConfig) -> Result<Self> {
        let driver = PostgresDriver {
            config,
            clients: Mutex::default(),
        };
        driver.client(None).await?;
        Ok(driver)
    }

    fn default_database(&self) -> &str {
        self.config.database.as_deref().unwrap_or(DEFAULT_DATABASE)
    }

    async fn open(&self, database: &str) -> Result<Client> {
        let c = &self.config;
        let mut config = Config::new();
        config
            .host(&c.host)
            .port(c.port)
            .user(&c.user)
            .password(&c.password)
            .dbname(database)
            .application_name("arumu")
            .connect_timeout(Duration::from_secs(match c.connect_timeout {
                0 => crate::timeout::CONNECT_SECONDS,
                seconds => seconds,
            }))
            .keepalives(true)
            .keepalives_idle(Duration::from_secs(60));
        // Not "prefer": a connection asked to be encrypted fails rather than going without.
        let client = match crate::tls::connector(c)? {
            Some(tls) => {
                config.ssl_mode(tokio_postgres::config::SslMode::Require);
                let (client, connection) = config.connect(tls).await?;
                // Ends when the client is dropped.
                tokio::spawn(connection);
                client
            }
            None => {
                let (client, connection) = config.connect(NoTls).await?;
                tokio::spawn(connection);
                client
            }
        };
        for statement in crate::timeout::startup_statements(&c.startup, Syntax::Postgres) {
            client.simple_query(&statement).await?;
        }
        Ok(client)
    }

    async fn client(&self, database: Option<&str>) -> Result<Arc<Client>> {
        let database = database.unwrap_or(self.default_database());
        let mut clients = self.clients.lock().await;
        if let Some(client) = clients.get(database).filter(|c| !c.is_closed()) {
            return Ok(client.clone());
        }
        let client = Arc::new(self.open(database).await?);
        clients.insert(database.to_owned(), client.clone());
        Ok(client)
    }

    /// The rows of a catalog query, which is recorded in no log.
    async fn catalog(&self, database: &str, sql: &str) -> Result<Vec<Vec<Value>>> {
        Ok(query(&*self.client(Some(database)).await?, sql).await?.rows)
    }

    async fn logged(&self, database: Option<&str>, sql: &str) -> Result<Rows> {
        let client = self.client(database).await?;
        let started = Instant::now();
        let outcome = query(&client, sql).await;
        let error = outcome.as_ref().err().map(Error::to_string);
        log::record(sql, started.elapsed(), error);
        outcome
    }

    fn qualified(&self, table: &str) -> String {
        format!(
            "{}.{}",
            self.escape_identifier(SCHEMA),
            self.escape_identifier(table)
        )
    }

    /// `public.table` as a literal that `::regclass` accepts.
    fn regclass(&self, table: &str) -> String {
        format!("{}::regclass", self.escape_literal(&self.qualified(table)))
    }

    fn identifiers(&self, names: &[String]) -> String {
        let escaped: Vec<String> = names.iter().map(|n| self.escape_identifier(n)).collect();
        escaped.join(", ")
    }

    /// The statements that turn `old` into `new`.
    fn alter_column(&self, table: &str, old: &ColumnInfo, new: &ColumnInfo) -> Vec<String> {
        let alter = format!("ALTER TABLE {}", self.qualified(table));
        let column = format!("{alter} ALTER COLUMN {}", self.escape_identifier(&old.name));
        let identity = |c: &ColumnInfo| c.extra.to_ascii_lowercase().contains("auto_increment");
        let mut statements = Vec::new();
        if old.column_type != new.column_type || old.collation != new.collation {
            let kind = new.column_type.trim();
            let collate = new
                .collation
                .as_deref()
                .filter(|c| !c.is_empty())
                .map_or(String::new(), |c| {
                    format!(" COLLATE {}", self.escape_identifier(c))
                });
            let using = format!("{}::{kind}", self.escape_identifier(&old.name));
            statements.push(format!("{column} TYPE {kind}{collate} USING {using}"));
        }
        if identity(old) && !identity(new) {
            statements.push(format!("{column} DROP IDENTITY IF EXISTS"));
        }
        if old.default != new.default && new.generated.is_none() {
            statements.push(match new.default.as_deref().filter(|d| !d.is_empty()) {
                Some(default) => format!("{column} SET DEFAULT {default}"),
                None => format!("{column} DROP DEFAULT"),
            });
        }
        if old.nullable != new.nullable {
            let action = if new.nullable { "DROP" } else { "SET" };
            statements.push(format!("{column} {action} NOT NULL"));
        }
        if identity(new) && !identity(old) {
            statements.push(format!("{column} ADD GENERATED BY DEFAULT AS IDENTITY"));
        }
        if old.comment != new.comment {
            statements.push(self.comment(table, &old.name, &new.comment));
        }
        // Last, so that the statements before it can use the old name.
        if old.name != new.name {
            statements.push(format!(
                "{alter} RENAME COLUMN {} TO {}",
                self.escape_identifier(&old.name),
                self.escape_identifier(&new.name)
            ));
        }
        statements
    }

    fn comment(&self, table: &str, column: &str, comment: &str) -> String {
        let value = if comment.is_empty() {
            "NULL".into()
        } else {
            self.escape_literal(comment)
        };
        format!(
            "COMMENT ON COLUMN {}.{} IS {value}",
            self.qualified(table),
            self.escape_identifier(column)
        )
    }

    fn add_column(&self, table: &str, column: &ColumnInfo) -> Result<Vec<String>> {
        if column.name.trim().is_empty() || column.column_type.trim().is_empty() {
            return Err(Error::Invalid("a column needs a name and a type".into()));
        }
        let mut sql = format!(
            "ALTER TABLE {} ADD COLUMN {} {}",
            self.qualified(table),
            self.escape_identifier(&column.name),
            column.column_type.trim()
        );
        if let Some(collation) = column.collation.as_deref().filter(|c| !c.is_empty()) {
            sql += &format!(" COLLATE {}", self.escape_identifier(collation));
        }
        if let Some((expression, _)) = &column.generated {
            sql += &format!(" GENERATED ALWAYS AS ({expression}) STORED");
        } else if column.extra.to_ascii_lowercase().contains("auto_increment") {
            sql += " GENERATED BY DEFAULT AS IDENTITY";
        } else if let Some(default) = column.default.as_deref().filter(|d| !d.trim().is_empty()) {
            sql += &format!(" DEFAULT {default}");
        }
        if !column.nullable {
            sql += " NOT NULL";
        }
        let mut statements = vec![sql];
        if !column.comment.is_empty() {
            statements.push(self.comment(table, &column.name, &column.comment));
        }
        Ok(statements)
    }

    async fn insert_batches(
        &self,
        client: &Client,
        target: &str,
        columns: &[String],
        rows: &[Vec<Value>],
    ) -> Result<()> {
        for batch in rows.chunks((INSERT_PARAMETERS / columns.len()).max(1)) {
            let tuples: Vec<String> = (0..batch.len())
                .map(|row| {
                    let places: Vec<String> = (0..columns.len())
                        .map(|c| self.placeholder(row * columns.len() + c))
                        .collect();
                    format!("({})", places.join(", "))
                })
                .collect();
            let sql = format!(
                "INSERT INTO {target} ({}) VALUES {}",
                self.identifiers(columns),
                tuples.join(", ")
            );
            let values: Vec<Untyped> = batch.iter().flatten().map(parameter).collect();
            let params: Vec<&(dyn ToSql + Sync)> =
                values.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
            client.execute(&sql, &params).await?;
        }
        Ok(())
    }
}

impl Dialect for PostgresDriver {
    fn escape_identifier(&self, name: &str) -> String {
        format!("\"{}\"", name.replace('"', "\"\""))
    }

    fn escape_literal(&self, value: &str) -> String {
        format!("'{}'", value.replace('\'', "''"))
    }

    fn placeholder(&self, index: usize) -> String {
        format!("${}", index + 1)
    }

    fn binary_literal(&self, bytes: &[u8]) -> String {
        format!("'{}'", hex_bytes(bytes))
    }

    fn syntax(&self) -> Syntax {
        Syntax::Postgres
    }
}

#[async_trait]
impl Driver for PostgresDriver {
    async fn databases(&self) -> Result<Vec<String>> {
        let sql = "SELECT datname FROM pg_database \
                   WHERE NOT datistemplate AND datallowconn ORDER BY datname";
        let rows = self.catalog(self.default_database(), sql).await?;
        Ok(rows.iter().map(|r| text(r.first())).collect())
    }

    async fn tables(&self, database: &str) -> Result<Vec<TableInfo>> {
        let sql = format!(
            "SELECT c.relname, pg_total_relation_size(c.oid) FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = '{SCHEMA}' AND c.relkind IN ('r', 'p', 'v', 'm', 'f') \
             ORDER BY c.relname"
        );
        let rows = self.catalog(database, &sql).await?;
        Ok(rows
            .iter()
            .map(|r| TableInfo {
                name: text(r.first()),
                size_bytes: text(r.get(1)).parse().unwrap_or(0),
            })
            .collect())
    }

    async fn columns(&self, database: &str, table: &str) -> Result<Vec<ColumnInfo>> {
        let sql = format!(
            "SELECT a.attname, format_type(a.atttypid, a.atttypmod), a.attnotnull, \
             EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = a.attrelid AND i.indisprimary \
             AND a.attnum = ANY (i.indkey)), pg_get_expr(d.adbin, d.adrelid), a.attidentity, \
             a.attgenerated, col_description(a.attrelid, a.attnum), \
             CASE WHEN a.attcollation <> t.typcollation THEN l.collname END \
             FROM pg_attribute a JOIN pg_type t ON t.oid = a.atttypid \
             LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
             LEFT JOIN pg_collation l ON l.oid = a.attcollation \
             WHERE a.attrelid = {} AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum",
            self.regclass(table)
        );
        let rows = self.catalog(database, &sql).await?;
        Ok(rows
            .iter()
            .map(|r| {
                let expression = matches!(r.get(4), Some(Value::Text(_))).then(|| text(r.get(4)));
                let generated = !text(r.get(6)).is_empty();
                let identity = !text(r.get(5)).is_empty();
                ColumnInfo {
                    name: text(r.first()),
                    column_type: text(r.get(1)),
                    nullable: text(r.get(2)) == "f",
                    primary_key: text(r.get(3)) == "t",
                    default: expression.clone().filter(|_| !generated),
                    extra: if identity {
                        "auto_increment".into()
                    } else {
                        String::new()
                    },
                    comment: text(r.get(7)),
                    collation: matches!(r.get(8), Some(Value::Text(_))).then(|| text(r.get(8))),
                    generated: expression.filter(|_| generated).map(|e| (e, true)),
                }
            })
            .collect())
    }

    async fn table_data(&self, request: &TableQuery) -> Result<TablePage> {
        let table = self.qualified(&request.table);
        let filter = match parse_filter(&request.filter) {
            Filter::None => String::new(),
            Filter::Raw(condition) => format!(" WHERE {condition}"),
            Filter::Search(term) => {
                let columns = self.columns(&request.database, &request.table).await?;
                let pattern = self.escape_literal(&format!("%{term}%"));
                let clauses: Vec<String> = columns
                    .iter()
                    .map(|c| {
                        format!(
                            "CAST({} AS TEXT) ILIKE {pattern}",
                            self.escape_identifier(&c.name)
                        )
                    })
                    .collect();
                if clauses.is_empty() {
                    String::new()
                } else {
                    format!(" WHERE {}", clauses.join(" OR "))
                }
            }
        };
        let order: Vec<String> = request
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
        let order = if order.is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {}", order.join(", "))
        };
        let select = format!(
            "SELECT * FROM {table}{filter}{order} LIMIT {} OFFSET {}",
            request.limit, request.offset
        );
        let count = format!("SELECT count(*) FROM {table}{filter}");
        let database = Some(request.database.as_str());
        let data = self.logged(database, &select).await?;
        let total = self.catalog(&request.database, &count).await?;
        Ok(TablePage {
            data,
            total: total
                .first()
                .map_or(0, |r| text(r.first()).parse().unwrap_or(0)),
        })
    }

    async fn execute(
        &self,
        database: Option<&str>,
        statements: &[String],
        cancel: &CancelHandle,
    ) -> Result<Vec<StatementRun>> {
        // Its own connection: closing it rolls back what was left open.
        let client = self
            .open(database.unwrap_or(self.default_database()))
            .await?;
        let pid = query(&client, "SELECT pg_backend_pid()").await?;
        let pid = pid
            .rows
            .first()
            .map_or(0, |r| text(r.first()).parse().unwrap_or(0));
        cancel.set(Some(Cancellation::Server(pid)));
        let mut runs = Vec::new();
        for sql in statements {
            let started = Instant::now();
            let outcome =
                crate::timeout::within(self.config.query_timeout, outputs(&client, sql)).await;
            if matches!(outcome, Err(Error::Timeout(_))) {
                let _ = self.cancel(cancel).await;
            }
            let duration = started.elapsed();
            log::record(sql, duration, outcome.as_ref().err().map(Error::to_string));
            let failed = outcome.is_err();
            runs.push(StatementRun { duration, outcome });
            let progress = cancel.progress();
            progress.advance();
            if progress.stops_after(failed) {
                break;
            }
        }
        cancel.set(None);
        Ok(runs)
    }

    async fn apply_row_edit(&self, database: &str, table: &str, edit: &RowEdit) -> Result<u64> {
        let built = build_row_edit(self, &self.qualified(table), edit)?;
        let client = self.client(Some(database)).await?;
        let values: Vec<Untyped> = built.params.iter().map(parameter).collect();
        let params: Vec<&(dyn ToSql + Sync)> =
            values.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
        let started = Instant::now();
        let outcome = client
            .execute(&built.sql, &params)
            .await
            .map_err(Error::from);
        let error = outcome.as_ref().err().map(Error::to_string);
        log::record(&built.sql, started.elapsed(), error);
        outcome
    }

    fn preview_row_edit(&self, _database: &str, table: &str, edit: &RowEdit) -> Result<String> {
        Ok(build_row_edit(self, &self.qualified(table), edit)?.display)
    }

    async fn close(&self) {
        self.clients.lock().await.clear();
    }
}

/// What a role can be, and what can be granted on a database.
const ROLE_ATTRIBUTES: &[&str] = &[
    "LOGIN",
    "SUPERUSER",
    "CREATEDB",
    "CREATEROLE",
    "REPLICATION",
    "BYPASSRLS",
];
const DATABASE_PRIVILEGES: &[&str] = &["CONNECT", "CREATE", "TEMPORARY"];

#[async_trait]
impl Admin for PostgresDriver {
    async fn indexes(&self, database: &str, table: &str) -> Result<Vec<IndexInfo>> {
        let sql = format!(
            "SELECT i.relname, x.indisprimary, x.indisunique, a.attname, am.amname, \
             (x.indoption[k.position - 1] & 1) \
             FROM pg_index x JOIN pg_class i ON i.oid = x.indexrelid \
             JOIN pg_am am ON am.oid = i.relam \
             JOIN unnest(x.indkey) WITH ORDINALITY k(attnum, position) ON true \
             JOIN pg_attribute a ON a.attrelid = x.indrelid AND a.attnum = k.attnum \
             WHERE x.indrelid = {} ORDER BY NOT x.indisprimary, i.relname, k.position",
            self.regclass(table)
        );
        let mut indexes: Vec<IndexInfo> = Vec::new();
        for row in self.catalog(database, &sql).await? {
            let name = text(row.first());
            if indexes.last().is_none_or(|i| i.name != name) {
                let kind = if text(row.get(1)) == "t" {
                    IndexKind::Primary
                } else if text(row.get(2)) == "t" {
                    IndexKind::Unique
                } else {
                    IndexKind::Index
                };
                indexes.push(IndexInfo {
                    name,
                    kind,
                    method: text(row.get(4)),
                    ..Default::default()
                });
            }
            if let Some(index) = indexes.last_mut() {
                index.columns.push(text(row.get(3)));
                index.lengths.push(None);
                index.descending.push(text(row.get(5)) == "1");
            }
        }
        Ok(indexes)
    }

    async fn checks(&self, database: &str, table: &str) -> Result<Vec<CheckConstraint>> {
        let sql = format!(
            "SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint \
             WHERE contype = 'c' AND conrelid = {} ORDER BY conname",
            self.regclass(table)
        );
        Ok(self
            .catalog(database, &sql)
            .await?
            .iter()
            .map(|row| {
                // The server writes `CHECK ((condition))`.
                let definition = text(row.get(1));
                let expression = definition
                    .strip_prefix("CHECK (")
                    .and_then(|d| {
                        d.strip_suffix(')')
                            .or_else(|| d.strip_suffix(") NOT VALID"))
                    })
                    .unwrap_or(&definition);
                CheckConstraint {
                    name: text(row.first()),
                    expression: expression.to_owned(),
                }
            })
            .collect())
    }

    fn supports_checks(&self) -> bool {
        true
    }

    async fn partitions(&self, database: &str, table: &str) -> Result<Vec<PartitionInfo>> {
        let sql = format!(
            "SELECT c.relname, pg_get_expr(c.relpartbound, c.oid), \
             CASE p.partstrat WHEN 'r' THEN 'RANGE' WHEN 'l' THEN 'LIST' ELSE 'HASH' END, \
             substring(pg_get_partkeydef(p.partrelid) from '\\((.*)\\)'), \
             c.reltuples::bigint, pg_total_relation_size(c.oid) \
             FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
             JOIN pg_partitioned_table p ON p.partrelid = i.inhparent \
             WHERE i.inhparent = {} ORDER BY c.relname",
            self.regclass(table)
        );
        let number = |value: Option<&Value>| text(value).parse::<u64>().ok();
        Ok(self
            .catalog(database, &sql)
            .await?
            .iter()
            .map(|row| PartitionInfo {
                name: text(row.first()),
                bounds: text(row.get(1)),
                method: text(row.get(2)),
                expression: text(row.get(3)),
                // The planner's estimate, which is negative before the first analyze.
                rows: number(row.get(4)),
                size_bytes: number(row.get(5)),
            })
            .collect())
    }

    fn supports_accounts(&self) -> bool {
        true
    }

    async fn accounts(&self) -> Result<Vec<Account>> {
        let sql = "SELECT rolname FROM pg_roles WHERE rolname !~ '^pg_' ORDER BY rolname";
        let rows = self.catalog(self.default_database(), sql).await?;
        Ok(rows
            .iter()
            .map(|row| Account {
                name: text(row.first()),
                host: String::new(),
            })
            .collect())
    }

    fn privilege_names(&self, scope: &str) -> &'static [&'static str] {
        if scope.is_empty() {
            ROLE_ATTRIBUTES
        } else {
            DATABASE_PRIVILEGES
        }
    }

    async fn privileges(&self, account: &Account, scope: &str) -> Result<Vec<String>> {
        let role = self.escape_literal(&account.name);
        if scope.is_empty() {
            let sql = format!(
                "SELECT rolcanlogin, rolsuper, rolcreatedb, rolcreaterole, rolreplication, \
                 rolbypassrls FROM pg_roles WHERE rolname = {role}"
            );
            let rows = self.catalog(self.default_database(), &sql).await?;
            let row = rows.first().cloned().unwrap_or_default();
            // In the order of `ROLE_ATTRIBUTES`.
            let held = [
                "LOGIN",
                "SUPERUSER",
                "CREATEDB",
                "CREATEROLE",
                "REPLICATION",
                "BYPASSRLS",
            ];
            return Ok(held
                .iter()
                .zip(&row)
                .filter(|(_, value)| matches!(value, Value::Text(t) if &**t == "t"))
                .map(|(name, _)| (*name).to_owned())
                .collect());
        }
        // What is granted to the role itself, not what it gets from PUBLIC or other roles.
        let sql = format!(
            "SELECT a.privilege_type FROM pg_database d, aclexplode(d.datacl) a \
             WHERE d.datname = {} AND a.grantee = (SELECT oid FROM pg_roles WHERE rolname = {role}) \
             ORDER BY 1",
            self.escape_literal(scope)
        );
        let rows = self.catalog(self.default_database(), &sql).await?;
        Ok(rows.iter().map(|r| text(r.first())).collect())
    }

    fn account_change_sql(&self, change: &AccountChange) -> Result<Vec<String>> {
        let role = |account: &Account| self.escape_identifier(&account.name);
        Ok(match change {
            AccountChange::Create { account, password } => {
                if account.name.is_empty() {
                    return Err(Error::Invalid("an account needs a name".into()));
                }
                if password.is_empty() {
                    vec![format!("CREATE ROLE {} WITH LOGIN", role(account))]
                } else {
                    vec![format!(
                        "CREATE ROLE {} WITH LOGIN PASSWORD {}",
                        role(account),
                        self.escape_literal(password)
                    )]
                }
            }
            AccountChange::Drop(account) => vec![format!("DROP ROLE {}", role(account))],
            AccountChange::Password { account, password } => vec![format!(
                "ALTER ROLE {} WITH PASSWORD {}",
                role(account),
                self.escape_literal(password)
            )],
            AccountChange::Grant {
                account,
                scope,
                privileges,
            } => {
                let privileges = checked(privileges, self.privilege_names(scope))?;
                if scope.is_empty() {
                    vec![format!(
                        "ALTER ROLE {} WITH {}",
                        role(account),
                        privileges.join(" ")
                    )]
                } else {
                    vec![format!(
                        "GRANT {} ON DATABASE {} TO {}",
                        privileges.join(", "),
                        self.escape_identifier(scope),
                        role(account)
                    )]
                }
            }
            AccountChange::Revoke {
                account,
                scope,
                privileges,
            } => {
                let privileges = checked(privileges, self.privilege_names(scope))?;
                if scope.is_empty() {
                    let off: Vec<String> = privileges.iter().map(|p| format!("NO{p}")).collect();
                    vec![format!(
                        "ALTER ROLE {} WITH {}",
                        role(account),
                        off.join(" ")
                    )]
                } else {
                    vec![format!(
                        "REVOKE {} ON DATABASE {} FROM {}",
                        privileges.join(", "),
                        self.escape_identifier(scope),
                        role(account)
                    )]
                }
            }
        })
    }

    fn index_methods(&self) -> &'static [&'static str] {
        &["btree", "hash", "gist", "gin", "brin", "spgist"]
    }

    async fn foreign_keys(&self, database: &str, table: &str) -> Result<Vec<ForeignKey>> {
        let sql = format!(
            "SELECT c.conname, a.attname, r.relname, f.attname, c.confupdtype, c.confdeltype \
             FROM pg_constraint c JOIN pg_class r ON r.oid = c.confrelid \
             JOIN unnest(c.conkey, c.confkey) WITH ORDINALITY k(own, other, position) ON true \
             JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.own \
             JOIN pg_attribute f ON f.attrelid = c.confrelid AND f.attnum = k.other \
             WHERE c.contype = 'f' AND c.conrelid = {} ORDER BY c.conname, k.position",
            self.regclass(table)
        );
        let mut keys: Vec<ForeignKey> = Vec::new();
        for row in self.catalog(database, &sql).await? {
            let name = text(row.first());
            if keys.last().is_none_or(|k| k.name != name) {
                keys.push(ForeignKey {
                    name,
                    referenced_table: text(row.get(2)),
                    on_update: rule(&text(row.get(4))),
                    on_delete: rule(&text(row.get(5))),
                    ..Default::default()
                });
            }
            if let Some(key) = keys.last_mut() {
                key.columns.push(text(row.get(1)));
                key.referenced_columns.push(text(row.get(3)));
            }
        }
        Ok(keys)
    }

    /// PostgreSQL keeps no `CREATE` text, so it is written from the catalog.
    async fn objects(&self, database: &str) -> Result<Vec<DbObject>> {
        let schema = self.escape_literal(SCHEMA);
        let queries = [
            (
                ObjectKind::View,
                format!(
                    "SELECT c.relname, NULL FROM pg_class c \
                     JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = {schema} AND c.relkind = 'v' ORDER BY c.relname"
                ),
            ),
            (
                ObjectKind::Function,
                format!(
                    "SELECT p.proname, pg_get_function_identity_arguments(p.oid) FROM pg_proc p \
                     JOIN pg_namespace n ON n.oid = p.pronamespace \
                     WHERE n.nspname = {schema} AND p.prokind = 'f' ORDER BY p.proname"
                ),
            ),
            (
                ObjectKind::Procedure,
                format!(
                    "SELECT p.proname, pg_get_function_identity_arguments(p.oid) FROM pg_proc p \
                     JOIN pg_namespace n ON n.oid = p.pronamespace \
                     WHERE n.nspname = {schema} AND p.prokind = 'p' ORDER BY p.proname"
                ),
            ),
            (
                ObjectKind::Trigger,
                format!(
                    "SELECT t.tgname, c.relname FROM pg_trigger t \
                     JOIN pg_class c ON c.oid = t.tgrelid \
                     JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = {schema} AND NOT t.tgisinternal ORDER BY t.tgname"
                ),
            ),
        ];
        let mut found = Vec::new();
        for (kind, sql) in queries {
            for row in self.catalog(database, &sql).await? {
                found.push(DbObject {
                    kind,
                    name: text(row.first()),
                    detail: (kind != ObjectKind::View).then(|| text(row.get(1))),
                });
            }
        }
        Ok(found)
    }

    async fn object_definition(&self, database: &str, object: &DbObject) -> Result<String> {
        let (schema, name) = (
            self.escape_literal(SCHEMA),
            self.escape_literal(&object.name),
        );
        let detail = self.escape_literal(object.detail.as_deref().unwrap_or_default());
        let sql = match object.kind {
            ObjectKind::View => format!(
                "SELECT 'CREATE OR REPLACE VIEW ' || quote_ident(n.nspname) || '.' || \
                 quote_ident(c.relname) || E' AS\\n' || pg_get_viewdef(c.oid, true) \
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = {schema} AND c.relname = {name} AND c.relkind = 'v'"
            ),
            ObjectKind::Function | ObjectKind::Procedure => format!(
                "SELECT pg_get_functiondef(p.oid) FROM pg_proc p \
                 JOIN pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname = {schema} AND p.proname = {name} \
                 AND pg_get_function_identity_arguments(p.oid) = {detail}"
            ),
            ObjectKind::Trigger => format!(
                "SELECT pg_get_triggerdef(t.oid) FROM pg_trigger t \
                 JOIN pg_class c ON c.oid = t.tgrelid \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = {schema} AND t.tgname = {name} AND c.relname = {detail}"
            ),
            ObjectKind::Event => return Err(Error::Invalid("PostgreSQL has no events".into())),
        };
        let rows = self.catalog(database, &sql).await?;
        Ok(text(rows.first().and_then(|r| r.first())))
    }

    async fn create_statement(&self, database: &str, table: &str) -> Result<String> {
        let mut lines: Vec<String> = self
            .columns(database, table)
            .await?
            .iter()
            .map(|c| {
                let mut line = format!("  {} {}", self.escape_identifier(&c.name), c.column_type);
                if let Some((expression, _)) = &c.generated {
                    line += &format!(" GENERATED ALWAYS AS ({expression}) STORED");
                }
                if c.extra.contains("auto_increment") {
                    line += " GENERATED BY DEFAULT AS IDENTITY";
                }
                if let Some(default) = &c.default {
                    line += &format!(" DEFAULT {default}");
                }
                if !c.nullable {
                    line += " NOT NULL";
                }
                line
            })
            .collect();
        let constraints = format!(
            "SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint \
             WHERE conrelid = {} AND contype <> 'n' ORDER BY contype <> 'p', conname",
            self.regclass(table)
        );
        for row in self.catalog(database, &constraints).await? {
            let name = self.escape_identifier(&text(row.first()));
            lines.push(format!("  CONSTRAINT {name} {}", text(row.get(1))));
        }
        let mut statement = format!(
            "CREATE TABLE {} (\n{}\n);",
            self.qualified(table),
            lines.join(",\n")
        );
        // Those that are not already implied by a constraint.
        let indexes = format!(
            "SELECT pg_get_indexdef(x.indexrelid) FROM pg_index x WHERE x.indrelid = {table} \
             AND NOT EXISTS (SELECT 1 FROM pg_constraint c WHERE c.conindid = x.indexrelid \
             AND c.conrelid = {table})",
            table = self.regclass(table)
        );
        for row in self.catalog(database, &indexes).await? {
            statement += &format!("\n{};", text(row.first()));
        }
        Ok(statement)
    }

    fn schema_change_sql(
        &self,
        database: &str,
        table: &str,
        change: &SchemaChange,
    ) -> Result<Vec<String>> {
        let ident = |name: &str| self.escape_identifier(name);
        let alter = format!("ALTER TABLE {}", self.qualified(table));
        let unsupported = || Err(Error::Invalid("not available in PostgreSQL".into()));
        let statements = match change {
            // Columns are always added at the end.
            SchemaChange::AddColumn { column, .. } => self.add_column(table, column)?,
            SchemaChange::ModifyColumn {
                old,
                column,
                position,
            } => {
                let statements = self.alter_column(table, old, column);
                if statements.is_empty() {
                    let message = if *position == Position::Unchanged {
                        "nothing to change"
                    } else {
                        "PostgreSQL cannot reorder columns"
                    };
                    return Err(Error::Invalid(message.into()));
                }
                statements
            }
            SchemaChange::DropColumn(name) => vec![format!("{alter} DROP COLUMN {}", ident(name))],
            SchemaChange::AddIndex(index) => {
                if index.columns.is_empty() {
                    return Err(Error::Invalid("an index needs columns".into()));
                }
                let columns = index_columns(self, index, false);
                let unique = match index.kind {
                    IndexKind::Primary => {
                        return Ok(vec![format!("{alter} ADD PRIMARY KEY ({columns})")]);
                    }
                    IndexKind::Unique => "UNIQUE ",
                    IndexKind::Index => "",
                    _ => return unsupported(),
                };
                let name = if index.name.is_empty() {
                    String::new()
                } else {
                    format!("{} ", ident(&index.name))
                };
                let using = index_method(index)?;
                vec![format!(
                    "CREATE {unique}INDEX {name}ON {}{using} ({columns})",
                    self.qualified(table)
                )]
            }
            SchemaChange::DropIndex(index) => {
                let name = ident(&index.name);
                // A primary or unique index may belong to a constraint.
                let mut statements = Vec::new();
                if index.kind != IndexKind::Index {
                    statements.push(format!("{alter} DROP CONSTRAINT IF EXISTS {name}"));
                }
                if index.kind != IndexKind::Primary {
                    statements.push(format!("DROP INDEX IF EXISTS {}.{name}", ident(SCHEMA)));
                }
                statements
            }
            SchemaChange::AddForeignKey(key) => {
                if key.columns.is_empty()
                    || key.referenced_table.is_empty()
                    || key.columns.len() != key.referenced_columns.len()
                {
                    return Err(Error::Invalid(
                        "a foreign key needs matching columns and a referenced table".into(),
                    ));
                }
                let mut sql = format!("{alter} ADD");
                if !key.name.is_empty() {
                    sql += &format!(" CONSTRAINT {}", ident(&key.name));
                }
                sql += &format!(
                    " FOREIGN KEY ({}) REFERENCES {} ({})",
                    self.identifiers(&key.columns),
                    self.qualified(&key.referenced_table),
                    self.identifiers(&key.referenced_columns)
                );
                for (clause, value) in
                    [("ON UPDATE", &key.on_update), ("ON DELETE", &key.on_delete)]
                {
                    if value.is_empty() {
                        continue;
                    }
                    let value = value.to_ascii_uppercase();
                    if !FOREIGN_KEY_RULES.contains(&value.as_str()) {
                        return Err(Error::Invalid(format!("invalid {clause} rule: {value}")));
                    }
                    sql += &format!(" {clause} {value}");
                }
                vec![sql]
            }
            SchemaChange::DropForeignKey(name) | SchemaChange::DropCheck(name) => {
                vec![format!("{alter} DROP CONSTRAINT {}", ident(name))]
            }
            SchemaChange::AddCheck(check) => {
                vec![format!("{alter} {}", add_check_clause(self, check)?)]
            }
            SchemaChange::SetOptions { old, new } => {
                crate::sql::objects::table_options(self, database, table, old, new)?
            }
        };
        // All or nothing: DDL is transactional here.
        if statements.len() == 1 {
            return Ok(statements);
        }
        let mut wrapped = vec!["BEGIN".to_owned()];
        wrapped.extend(statements);
        wrapped.push("COMMIT".into());
        Ok(wrapped)
    }

    async fn table_options(&self, database: &str, table: &str) -> Result<Option<TableOptions>> {
        let sql = format!(
            "SELECT coalesce(obj_description({}, 'pg_class'), '')",
            self.regclass(table)
        );
        let rows = self.catalog(database, &sql).await?;
        Ok(rows.first().map(|row| TableOptions {
            comment: Some(text(row.first())),
            ..Default::default()
        }))
    }

    async fn completions(&self, database: &str) -> Result<Vec<(String, Vec<String>)>> {
        let sql = format!(
            "SELECT table_name, column_name FROM information_schema.columns \
             WHERE table_schema = '{SCHEMA}' ORDER BY table_name, ordinal_position"
        );
        let mut tables: Vec<(String, Vec<String>)> = Vec::new();
        for row in self.catalog(database, &sql).await? {
            let (table, column) = (text(row.first()), text(row.get(1)));
            match tables.last_mut().filter(|(name, _)| *name == table) {
                Some((_, columns)) => columns.push(column),
                None => tables.push((table, vec![column])),
            }
        }
        Ok(tables)
    }

    async fn insert_rows(
        &self,
        database: &str,
        table: &str,
        columns: &[String],
        rows: &[Vec<Value>],
    ) -> Result<u64> {
        if columns.is_empty() || rows.is_empty() {
            return Ok(0);
        }
        if rows.iter().any(|r| r.len() != columns.len()) {
            return Err(Error::Invalid("every row needs a value per column".into()));
        }
        let target = self.qualified(table);
        let started = Instant::now();
        // Dropped on failure, which rolls the transaction back.
        let client = self.open(database).await?;
        client.batch_execute("BEGIN").await?;
        let mut outcome = self.insert_batches(&client, &target, columns, rows).await;
        if outcome.is_ok() {
            outcome = client.batch_execute("COMMIT").await.map_err(Error::from);
        }
        let summary = format!("INSERT INTO {target} ({} rows)", rows.len());
        let error = outcome.as_ref().err().map(Error::to_string);
        log::record(&summary, started.elapsed(), error);
        outcome.map(|()| rows.len() as u64)
    }

    async fn cancel(&self, handle: &CancelHandle) -> Result<()> {
        handle.mark_cancelled();
        if let Some(Cancellation::Server(pid)) = handle.get() {
            let sql = format!("SELECT pg_cancel_backend({pid})");
            query(&*self.client(None).await?, &sql).await?;
        }
        Ok(())
    }

    async fn processes(&self) -> Result<Rows> {
        let sql = "SELECT pid AS \"Id\", usename AS \"User\", client_addr AS \"Host\", \
                   datname AS \"db\", backend_type AS \"Command\", \
                   extract(epoch FROM now() - query_start)::bigint AS \"Time\", \
                   state AS \"State\", query AS \"Info\" FROM pg_stat_activity ORDER BY pid";
        self.logged(None, sql).await
    }

    async fn kill_process(&self, id: u64) -> Result<()> {
        let sql = format!("SELECT pg_terminate_backend({id})");
        self.logged(None, &sql).await.map(drop)
    }

    async fn command_statistics(&self) -> Result<Vec<(String, String)>> {
        // The server keeps no count of statements by kind, only of the rows each kind touched.
        let sql = "SELECT tup_returned::text AS returned, tup_fetched::text AS fetched, \
                   tup_inserted::text AS inserted, tup_updated::text AS updated, \
                   tup_deleted::text AS deleted FROM pg_stat_database \
                   WHERE datname = current_database()";
        let counts = first_row(&self.logged(None, sql).await?)
            .into_iter()
            .map(|(name, count)| (name, count.parse().unwrap_or(0)))
            .collect();
        Ok(shares(counts))
    }

    async fn table_details(&self, database: &str) -> Result<Rows> {
        let schema = self.escape_literal(SCHEMA);
        let sql = format!(
            "SELECT c.relname::text AS \"Name\", \
             CASE c.relkind WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW' \
             ELSE 'BASE TABLE' END AS \"Kind\", \
             greatest(c.reltuples, 0)::bigint::text AS \"Rows\", \
             pg_total_relation_size(c.oid)::text AS \"Size\", \
             coalesce(obj_description(c.oid, 'pg_class'), '') AS \"Comment\" \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = {schema} AND c.relkind IN ('r', 'p', 'v', 'm') \
             ORDER BY c.relname"
        );
        self.logged(Some(database), &sql).await
    }

    async fn server_info(&self) -> Result<Vec<(String, String)>> {
        let sql = "SELECT version() AS \"Version\", current_user::text AS \"User\", \
                   current_database()::text AS \"Database\", \
                   coalesce(inet_server_port()::text, '') AS \"Port\", \
                   current_setting('server_encoding') AS \"Character set\", \
                   (extract(epoch FROM now() - pg_postmaster_start_time())::bigint)::text \
                   AS \"Uptime\"";
        Ok(first_row(&self.logged(None, sql).await?))
    }

    async fn variables(&self) -> Result<(Rows, Rows)> {
        let settings = "SELECT name AS \"Variable_name\", setting AS \"Value\" \
                        FROM pg_settings ORDER BY name";
        let status = "SELECT s.key AS \"Variable_name\", s.value AS \"Value\" \
                      FROM pg_stat_database d, jsonb_each_text(to_jsonb(d)) s \
                      WHERE d.datname = current_database()";
        Ok((
            self.logged(None, settings).await?,
            self.logged(None, status).await?,
        ))
    }

    fn maintenance_operations(&self) -> &'static [&'static str] {
        &["ANALYZE", "VACUUM", "REINDEX"]
    }

    fn column_types(&self) -> &'static [TypeFamily] {
        const fn family(name: &'static str, types: &'static [&'static str]) -> TypeFamily {
            TypeFamily { name, types }
        }
        const TYPES: &[TypeFamily] = &[
            family(
                "Integer",
                &["SMALLINT", "INTEGER", "BIGINT", "SERIAL", "BIGSERIAL"],
            ),
            family("Real", &["DECIMAL", "NUMERIC", "REAL", "DOUBLE PRECISION"]),
            family("Text", &["CHAR", "VARCHAR", "TEXT"]),
            family("Binary", &["BYTEA"]),
            family(
                "Time",
                &[
                    "DATE",
                    "TIME",
                    "TIMETZ",
                    "TIMESTAMP",
                    "TIMESTAMPTZ",
                    "INTERVAL",
                ],
            ),
            family("Boolean", &["BOOLEAN"]),
            family("UUID", &["UUID"]),
            family("JSON", &["JSON", "JSONB"]),
            family("Network", &["INET", "CIDR", "MACADDR"]),
        ];
        TYPES
    }

    async fn maintain(&self, database: &str, table: &str, operation: &str) -> Result<Vec<String>> {
        let target = self.qualified(table);
        let sql = match operation {
            "ANALYZE" | "VACUUM" => format!("{operation} {target}"),
            "REINDEX" => format!("REINDEX TABLE {target}"),
            other => return Err(Error::Invalid(format!("unknown operation: {other}"))),
        };
        self.logged(Some(database), &sql).await?;
        Ok(Vec::new())
    }
}
