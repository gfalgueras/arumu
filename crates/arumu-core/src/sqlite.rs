//! SQLite database files. Every operation opens its own connection, on a
//! blocking thread, so that an unfinished transaction never outlives a script.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, params_from_iter};

use crate::admin::{Cancellation, TableState, TypeFamily, index_columns};

mod rebuild;
use crate::sql::{Filter, Syntax, build_row_edit, parse_filter};
use crate::{
    Admin, CancelHandle, CheckConstraint, ColumnInfo, ConnectionConfig, DbObject, Definition,
    Dialect, Driver, Error, ForeignKey, IndexInfo, IndexKind, ObjectKind, QueryOutput, Result,
    RowEdit, Rows, SchemaChange, SortDirection, StatementRun, TableInfo, TablePage, TableQuery,
    Value, log,
};

/// The only database a connection shows.
const MAIN: &str = "main";

pub struct SqliteDriver {
    path: PathBuf,
    /// Statements run on each connection as it opens.
    startup: String,
    /// Seconds a statement may take; zero for no limit.
    query_timeout: u64,
}

/// When the statement running began, for the watcher that stops one that takes too long.
#[derive(Default)]
struct Clock {
    began: std::sync::Mutex<Option<Instant>>,
    /// Set by the watcher when it interrupted the statement running.
    interrupted: std::sync::atomic::AtomicBool,
    finished: std::sync::atomic::AtomicBool,
}

impl Clock {
    fn start(&self) {
        self.interrupted.store(false, Ordering::Relaxed);
        *self.began.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    /// Ends the statement; whether the watcher had interrupted it.
    fn stop(&self) -> bool {
        *self.began.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.interrupted.load(Ordering::Relaxed)
    }

    /// Whether the statement has run for more than `limit` seconds, which is then noted.
    fn overdue(&self, limit: u64) -> bool {
        let began = *self.began.lock().unwrap_or_else(|e| e.into_inner());
        let over = began.is_some_and(|b| b.elapsed() > Duration::from_secs(limit));
        if over {
            self.interrupted.store(true, Ordering::Relaxed);
            *self.began.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        over
    }
}

fn open(path: &PathBuf, startup: &str) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    if !startup.trim().is_empty() {
        conn.execute_batch(startup)?;
    }
    Ok(conn)
}

fn to_value(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::text(i.to_string()),
        // `{:?}` keeps the `.0` that tells a real from an integer.
        ValueRef::Real(f) => Value::text(format!("{f:?}")),
        ValueRef::Text(bytes) => Value::text(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => Value::Binary(bytes.into()),
    }
}

fn parameter(value: &Value) -> rusqlite::types::Value {
    match value {
        Value::Null => rusqlite::types::Value::Null,
        Value::Text(text) => rusqlite::types::Value::Text(text.to_string()),
        Value::Binary(bytes) => rusqlite::types::Value::Blob(bytes.to_vec()),
    }
}

/// Runs one statement, returning its rows or how many it changed.
fn run_one(conn: &Connection, sql: &str, params: &[Value]) -> Result<QueryOutput> {
    let mut statement = conn.prepare(sql)?;
    let count = statement.column_count();
    if count == 0 {
        let before = conn.total_changes();
        statement.execute(params_from_iter(params.iter().map(parameter)))?;
        return Ok(QueryOutput::Done {
            affected_rows: conn.total_changes() - before,
            last_insert_id: None,
        });
    }
    let columns = statement.column_names().map(str::to_owned).collect();
    let mut result = statement.query(params_from_iter(params.iter().map(parameter)))?;
    let mut kept = Rows {
        columns,
        ..Default::default()
    };
    while let Some(row) = result.next()? {
        if kept.rows.len() == crate::mysql::MAX_RESULT_ROWS {
            kept.truncated = true;
            break;
        }
        let values = (0..count)
            .map(|i| row.get_ref(i).map(to_value))
            .collect::<rusqlite::Result<_>>()?;
        kept.rows.push(values);
    }
    Ok(QueryOutput::Rows(kept))
}

fn rows(conn: &Connection, sql: &str, params: &[Value]) -> Result<Vec<Vec<Value>>> {
    match run_one(conn, sql, params)? {
        QueryOutput::Rows(rows) => Ok(rows.rows),
        QueryOutput::Done { .. } => Ok(Vec::new()),
    }
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::Text(text)) => text.to_string(),
        _ => String::new(),
    }
}

fn read_columns(conn: &Connection, table: &str) -> Result<Vec<ColumnInfo>> {
    let sql = "SELECT name, type, \"notnull\", dflt_value, pk, hidden \
               FROM pragma_table_xinfo(?1) ORDER BY cid";
    Ok(rows(conn, sql, &[Value::text(table)])?
        .iter()
        // 1 marks the hidden columns of virtual tables.
        .filter(|r| text(r.get(5)) != "1")
        .map(|r| {
            let hidden = text(r.get(5));
            ColumnInfo {
                name: text(r.first()),
                column_type: text(r.get(1)),
                nullable: text(r.get(2)) == "0",
                primary_key: text(r.get(4)) != "0",
                default: matches!(r.get(3), Some(Value::Text(_))).then(|| text(r.get(3))),
                // SQLite does not report the expression of a generated column.
                generated: (hidden == "2" || hidden == "3").then(|| (String::new(), hidden == "3")),
                ..Default::default()
            }
        })
        .collect())
}

impl SqliteDriver {
    /// Creates the file if it does not exist.
    pub async fn connect(config: ConnectionConfig) -> Result<Self> {
        if config.file_path.trim().is_empty() {
            return Err(Error::Invalid("no database file".into()));
        }
        let driver = SqliteDriver {
            path: config.file_path.into(),
            startup: config.startup,
            query_timeout: config.query_timeout,
        };
        // Fails on a file that is not a database.
        driver
            .with(|conn| rows(conn, "SELECT count(*) FROM sqlite_master", &[]))
            .await?;
        Ok(driver)
    }

    async fn with<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (path, startup) = (self.path.clone(), self.startup.clone());
        tokio::task::spawn_blocking(move || work(&open(&path, &startup)?))
            .await
            .map_err(|e| Error::Database(e.to_string()))?
    }

    fn unsupported<T>() -> Result<T> {
        Err(Error::Invalid("not available in SQLite".into()))
    }
}

impl Dialect for SqliteDriver {
    fn escape_identifier(&self, name: &str) -> String {
        format!("\"{}\"", name.replace('"', "\"\""))
    }

    fn escape_literal(&self, value: &str) -> String {
        format!("'{}'", value.replace('\'', "''"))
    }

    fn placeholder(&self, _index: usize) -> String {
        "?".into()
    }

    fn syntax(&self) -> Syntax {
        Syntax::Sqlite
    }
}

#[async_trait]
impl Driver for SqliteDriver {
    async fn databases(&self) -> Result<Vec<String>> {
        Ok(vec![MAIN.into()])
    }

    async fn tables(&self, _database: &str) -> Result<Vec<TableInfo>> {
        self.with(|conn| {
            let sql = "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') \
                       AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name";
            Ok(rows(conn, sql, &[])?
                .iter()
                .map(|r| TableInfo {
                    name: text(r.first()),
                    size_bytes: 0,
                })
                .collect())
        })
        .await
    }

    async fn columns(&self, _database: &str, table: &str) -> Result<Vec<ColumnInfo>> {
        let table = table.to_owned();
        self.with(move |conn| read_columns(conn, &table)).await
    }

    async fn table_data(&self, query: &TableQuery) -> Result<TablePage> {
        let table = self.escape_identifier(&query.table);
        let mut params = Vec::new();
        let filter = match parse_filter(&query.filter) {
            Filter::None => String::new(),
            Filter::Raw(condition) => format!(" WHERE {condition}"),
            Filter::Search(term) => {
                let columns = self.columns(&query.database, &query.table).await?;
                let pattern = Value::text(format!("%{term}%"));
                let clauses: Vec<String> = columns
                    .iter()
                    .map(|c| {
                        params.push(pattern.clone());
                        format!("CAST({} AS TEXT) LIKE ?", self.escape_identifier(&c.name))
                    })
                    .collect();
                if clauses.is_empty() {
                    String::new()
                } else {
                    format!(" WHERE {}", clauses.join(" OR "))
                }
            }
        };
        let order: Vec<String> = query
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
            query.limit, query.offset
        );
        let count = format!("SELECT count(*) FROM {table}{filter}");
        let logged = select.clone();
        let started = Instant::now();
        let outcome = self
            .with(move |conn| {
                let total = rows(conn, &count, &params)?;
                let total = total
                    .first()
                    .map_or(0, |r| text(r.first()).parse().unwrap_or(0));
                match run_one(conn, &select, &params)? {
                    QueryOutput::Rows(data) => Ok(TablePage { data, total }),
                    QueryOutput::Done { .. } => Err(Error::Invalid("not a query".into())),
                }
            })
            .await;
        let error = outcome.as_ref().err().map(Error::to_string);
        log::record(&logged, started.elapsed(), error);
        outcome
    }

    async fn execute(
        &self,
        _database: Option<&str>,
        statements: &[String],
        cancel: &CancelHandle,
    ) -> Result<Vec<StatementRun>> {
        let (path, startup) = (self.path.clone(), self.startup.clone());
        let conn = tokio::task::spawn_blocking(move || open(&path, &startup))
            .await
            .map_err(|e| Error::Database(e.to_string()))??;
        let interrupt = Arc::new(conn.get_interrupt_handle());
        let stopper = interrupt.clone();
        cancel.set(Some(Cancellation::Interrupt(Arc::new(move || {
            stopper.interrupt()
        }))));
        let statements = statements.to_vec();
        let progress = cancel.progress();
        // A statement that runs past the limit is interrupted from here, as the thread that runs
        // it cannot look at the clock.
        let limit = self.query_timeout;
        let clock = Arc::new(Clock::default());
        let watcher = (limit > 0).then(|| {
            let (clock, interrupt) = (clock.clone(), interrupt.clone());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if clock.finished.load(Ordering::Relaxed) {
                        break;
                    }
                    if clock.overdue(limit) {
                        interrupt.interrupt();
                    }
                }
            })
        });
        let timing = clock.clone();
        let runs = tokio::task::spawn_blocking(move || {
            let mut runs = Vec::new();
            for sql in &statements {
                let started = Instant::now();
                timing.start();
                let mut outcome = run_one(&conn, sql, &[]).map(|output| vec![output]);
                if timing.stop() && outcome.is_err() {
                    outcome = Err(Error::Timeout(limit));
                }
                let duration = started.elapsed();
                log::record(sql, duration, outcome.as_ref().err().map(Error::to_string));
                let failed = outcome.is_err();
                runs.push(StatementRun { duration, outcome });
                progress.advance();
                if progress.stops_after(failed) {
                    break;
                }
            }
            runs
        })
        .await
        .map_err(|e| Error::Database(e.to_string()));
        clock.finished.store(true, Ordering::Relaxed);
        if let Some(watcher) = watcher {
            watcher.abort();
        }
        cancel.set(None);
        runs
    }

    async fn apply_row_edit(&self, _database: &str, table: &str, edit: &RowEdit) -> Result<u64> {
        let built = build_row_edit(self, &self.escape_identifier(table), edit)?;
        let logged = built.sql.clone();
        let started = Instant::now();
        let outcome = self
            .with(move |conn| run_one(conn, &built.sql, &built.params))
            .await;
        let error = outcome.as_ref().err().map(Error::to_string);
        log::record(&logged, started.elapsed(), error);
        match outcome? {
            QueryOutput::Done { affected_rows, .. } => Ok(affected_rows),
            QueryOutput::Rows(_) => Ok(0),
        }
    }

    fn preview_row_edit(&self, _database: &str, table: &str, edit: &RowEdit) -> Result<String> {
        Ok(build_row_edit(self, &self.escape_identifier(table), edit)?.display)
    }

    async fn close(&self) {}
}

#[async_trait]
impl Admin for SqliteDriver {
    async fn indexes(&self, database: &str, table: &str) -> Result<Vec<IndexInfo>> {
        let columns = self.columns(database, table).await?;
        let table = table.to_owned();
        self.with(move |conn| {
            let list = "SELECT name, \"unique\", origin FROM pragma_index_list(?1) ORDER BY name";
            let mut indexes = Vec::new();
            for index in rows(conn, list, &[Value::text(table)])? {
                let name = text(index.first());
                let parts = "SELECT name, desc FROM pragma_index_xinfo(?1) WHERE key = 1 \
                             ORDER BY seqno";
                let parts = rows(conn, parts, &[Value::text(name.as_str())])?;
                indexes.push(IndexInfo {
                    columns: parts.iter().map(|r| text(r.first())).collect(),
                    descending: parts.iter().map(|r| text(r.get(1)) == "1").collect(),
                    kind: match (text(index.get(2)).as_str(), text(index.get(1)).as_str()) {
                        ("pk", _) => IndexKind::Primary,
                        (_, "1") => IndexKind::Unique,
                        _ => IndexKind::Index,
                    },
                    name,
                    ..Default::default()
                });
            }
            // An INTEGER PRIMARY KEY is the row id and has no index of its own.
            let keys: Vec<String> = columns
                .iter()
                .filter(|c| c.primary_key)
                .map(|c| c.name.clone())
                .collect();
            if !keys.is_empty() && !indexes.iter().any(|i| i.kind == IndexKind::Primary) {
                indexes.insert(
                    0,
                    IndexInfo {
                        name: "PRIMARY".into(),
                        columns: keys,
                        kind: IndexKind::Primary,
                        ..Default::default()
                    },
                );
            }
            Ok(indexes)
        })
        .await
    }

    async fn checks(&self, _database: &str, _table: &str) -> Result<Vec<CheckConstraint>> {
        Ok(Vec::new())
    }

    fn supports_checks(&self) -> bool {
        false
    }

    async fn foreign_keys(&self, _database: &str, table: &str) -> Result<Vec<ForeignKey>> {
        let table = table.to_owned();
        self.with(move |conn| {
            let sql = "SELECT id, \"table\", \"from\", \"to\", on_update, on_delete \
                       FROM pragma_foreign_key_list(?1) ORDER BY id, seq";
            let mut keys: Vec<ForeignKey> = Vec::new();
            for row in rows(conn, sql, &[Value::text(table)])? {
                let name = format!("fk_{}", text(row.first()));
                if keys.last().is_none_or(|k| k.name != name) {
                    keys.push(ForeignKey {
                        name,
                        referenced_table: text(row.get(1)),
                        on_update: text(row.get(4)),
                        on_delete: text(row.get(5)),
                        ..Default::default()
                    });
                }
                if let Some(key) = keys.last_mut() {
                    key.columns.push(text(row.get(2)));
                    key.referenced_columns.push(text(row.get(3)));
                }
            }
            Ok(keys)
        })
        .await
    }

    async fn objects(&self, _database: &str) -> Result<Vec<DbObject>> {
        self.with(|conn| {
            let sql = "SELECT type, name, tbl_name FROM sqlite_master \
                       WHERE type IN ('view', 'trigger') ORDER BY name";
            Ok(rows(conn, sql, &[])?
                .iter()
                .map(|r| {
                    let view = text(r.first()) == "view";
                    DbObject {
                        kind: if view {
                            ObjectKind::View
                        } else {
                            ObjectKind::Trigger
                        },
                        name: text(r.get(1)),
                        detail: (!view).then(|| text(r.get(2))),
                    }
                })
                .collect())
        })
        .await
    }

    async fn object_definition(&self, _database: &str, object: &DbObject) -> Result<String> {
        let (kind, name) = (object.kind.keyword().to_lowercase(), object.name.clone());
        self.with(move |conn| {
            let sql = "SELECT sql FROM sqlite_master WHERE type = ?1 AND name = ?2";
            let found = rows(conn, sql, &[Value::text(kind), Value::text(name)])?;
            Ok(found
                .first()
                .map(|r| format!("{};", text(r.first())))
                .unwrap_or_default())
        })
        .await
    }

    async fn definition(&self, _database: &str, table: &str) -> Result<Definition> {
        let table = table.to_owned();
        self.with(move |conn| {
            let sql = "SELECT type, sql FROM sqlite_master WHERE tbl_name = ?1 \
                       AND sql IS NOT NULL ORDER BY name";
            let mut parts = Definition::default();
            for row in rows(conn, sql, &[Value::text(table)])? {
                let statement = text(row.get(1));
                match text(row.first()).as_str() {
                    "table" => parts.table = statement,
                    "index" => parts.indexes.push(statement),
                    "trigger" => parts.triggers.push(statement),
                    _ => {}
                }
            }
            Ok(parts)
        })
        .await
    }

    fn schema_change_sql_for(
        &self,
        database: &str,
        table: &str,
        change: &SchemaChange,
        state: &TableState,
    ) -> Result<Vec<String>> {
        let plain = self.schema_change_sql(database, table, change);
        let keyed =
            matches!(change, SchemaChange::DropColumn(name) if rebuild::is_key(state, name));
        let moved = rebuild::moves(state, change);
        if (plain.is_ok() && !keyed && !moved) || !rebuild::handles(change) {
            return plain;
        }
        rebuild::sql(self, table, change, state)
    }

    fn atomic_script(&self, statements: Vec<String>) -> Vec<String> {
        rebuild::atomic(statements)
    }

    async fn create_statement(&self, _database: &str, table: &str) -> Result<String> {
        let table = table.to_owned();
        self.with(move |conn| {
            let sql = "SELECT sql FROM sqlite_master WHERE tbl_name = ?1 AND sql IS NOT NULL \
                       ORDER BY type NOT IN ('table', 'view'), name";
            let statements: Vec<String> = rows(conn, sql, &[Value::text(table)])?
                .iter()
                .map(|r| format!("{};", text(r.first())))
                .collect();
            Ok(statements.join("\n"))
        })
        .await
    }

    fn schema_change_sql(
        &self,
        _database: &str,
        table: &str,
        change: &SchemaChange,
    ) -> Result<Vec<String>> {
        let ident = |name: &str| self.escape_identifier(name);
        let alter = format!("ALTER TABLE {}", ident(table));
        let sql = match change {
            // Columns are always added at the end.
            SchemaChange::AddColumn { column, .. } => {
                if column.name.trim().is_empty() {
                    return Err(Error::Invalid("a column needs a name".into()));
                }
                let mut sql = format!(
                    "{alter} ADD COLUMN {} {}",
                    ident(&column.name),
                    column.column_type.trim()
                );
                if !column.nullable {
                    sql += " NOT NULL";
                }
                if let Some(default) = column.default.as_deref().filter(|d| !d.trim().is_empty()) {
                    sql += &format!(" DEFAULT {default}");
                }
                sql
            }
            SchemaChange::ModifyColumn { old, column, .. } => {
                let renamed_only = ColumnInfo {
                    name: old.name.clone(),
                    primary_key: old.primary_key,
                    ..column.clone()
                } == *old;
                if !renamed_only || column.name == old.name {
                    return Err(Error::Invalid(
                        "SQLite can only rename a column; other changes need the table rebuilt"
                            .into(),
                    ));
                }
                format!(
                    "{alter} RENAME COLUMN {} TO {}",
                    ident(&old.name),
                    ident(&column.name)
                )
            }
            SchemaChange::DropColumn(name) => format!("{alter} DROP COLUMN {}", ident(name)),
            SchemaChange::AddIndex(index) => {
                let unique = match index.kind {
                    IndexKind::Unique => "UNIQUE ",
                    IndexKind::Index => "",
                    _ => return Self::unsupported(),
                };
                if index.columns.is_empty() {
                    return Err(Error::Invalid("an index needs columns".into()));
                }
                let name = if index.name.is_empty() {
                    format!("{table}_{}", index.columns.join("_"))
                } else {
                    index.name.clone()
                };
                format!(
                    "CREATE {unique}INDEX {} ON {} ({})",
                    ident(&name),
                    ident(table),
                    index_columns(self, index, false)
                )
            }
            SchemaChange::DropIndex(index) if index.kind != IndexKind::Primary => {
                format!("DROP INDEX {}", ident(&index.name))
            }
            _ => return Self::unsupported(),
        };
        Ok(vec![sql])
    }

    async fn completions(&self, _database: &str) -> Result<Vec<(String, Vec<String>)>> {
        self.with(|conn| {
            let sql = "SELECT m.name, p.name FROM sqlite_master m \
                       JOIN pragma_table_info(m.name) p \
                       WHERE m.type IN ('table', 'view') ORDER BY m.name, p.cid";
            let mut tables: Vec<(String, Vec<String>)> = Vec::new();
            for row in rows(conn, sql, &[])? {
                let (table, column) = (text(row.first()), text(row.get(1)));
                match tables.last_mut().filter(|(name, _)| *name == table) {
                    Some((_, columns)) => columns.push(column),
                    None => tables.push((table, vec![column])),
                }
            }
            Ok(tables)
        })
        .await
    }

    async fn insert_rows(
        &self,
        _database: &str,
        table: &str,
        columns: &[String],
        values: &[Vec<Value>],
    ) -> Result<u64> {
        if columns.is_empty() || values.is_empty() {
            return Ok(0);
        }
        if values.iter().any(|r| r.len() != columns.len()) {
            return Err(Error::Invalid("every row needs a value per column".into()));
        }
        let names: Vec<String> = columns.iter().map(|c| self.escape_identifier(c)).collect();
        let target = self.escape_identifier(table);
        let sql = format!(
            "INSERT INTO {target} ({}) VALUES ({})",
            names.join(", "),
            vec!["?"; columns.len()].join(", ")
        );
        let summary = format!("INSERT INTO {target} ({} rows)", values.len());
        let values = values.to_vec();
        let started = Instant::now();
        let outcome = self
            .with(move |conn| {
                // Dropped without a commit, the transaction rolls back.
                let transaction = conn.unchecked_transaction()?;
                let mut statement = transaction.prepare(&sql)?;
                for row in &values {
                    statement.execute(params_from_iter(row.iter().map(parameter)))?;
                }
                drop(statement);
                transaction.commit()?;
                Ok(values.len() as u64)
            })
            .await;
        let error = outcome.as_ref().err().map(Error::to_string);
        log::record(&summary, started.elapsed(), error);
        outcome
    }

    async fn cancel(&self, handle: &CancelHandle) -> Result<()> {
        handle.mark_cancelled();
        if let Some(Cancellation::Interrupt(interrupt)) = handle.get() {
            interrupt();
        }
        Ok(())
    }

    async fn processes(&self) -> Result<Rows> {
        Self::unsupported()
    }

    async fn kill_process(&self, _id: u64) -> Result<()> {
        Self::unsupported()
    }

    async fn command_statistics(&self) -> Result<Vec<(String, String)>> {
        Self::unsupported()
    }

    async fn table_details(&self, _database: &str) -> Result<Rows> {
        self.with(|conn| {
            let sql = "SELECT name AS Name, \
                       CASE type WHEN 'view' THEN 'VIEW' ELSE 'BASE TABLE' END AS Kind \
                       FROM sqlite_master WHERE type IN ('table', 'view') \
                       AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name";
            Ok(Rows {
                columns: vec!["Name".into(), "Kind".into()],
                rows: rows(conn, sql, &[])?,
                truncated: false,
            })
        })
        .await
    }

    async fn server_info(&self) -> Result<Vec<(String, String)>> {
        self.with(|conn| {
            let sql = "SELECT sqlite_version() AS Version, \
                       (SELECT encoding FROM pragma_encoding) AS \"Character set\", \
                       (SELECT file FROM pragma_database_list WHERE name = 'main') AS File";
            let names = ["Version", "Character set", "File"];
            let row = rows(conn, sql, &[])?.into_iter().next().unwrap_or_default();
            Ok(names
                .iter()
                .zip(&row)
                .map(|(name, value)| ((*name).to_owned(), text(Some(value))))
                .collect())
        })
        .await
    }

    async fn variables(&self) -> Result<(Rows, Rows)> {
        Self::unsupported()
    }

    fn maintenance_operations(&self) -> &'static [&'static str] {
        &["ANALYZE", "VACUUM", "REINDEX", "CHECK"]
    }

    fn column_types(&self) -> &'static [TypeFamily] {
        const fn family(name: &'static str, types: &'static [&'static str]) -> TypeFamily {
            TypeFamily { name, types }
        }
        const TYPES: &[TypeFamily] = &[
            family(
                "Integer",
                &["INTEGER", "TINYINT", "SMALLINT", "MEDIUMINT", "BIGINT"],
            ),
            family("Real", &["REAL", "FLOAT", "DOUBLE", "DECIMAL", "NUMERIC"]),
            family(
                "Text",
                &["TEXT", "CHAR", "VARCHAR", "NCHAR", "NVARCHAR", "CLOB"],
            ),
            family("Binary", &["BLOB"]),
            family("Date", &["DATE", "DATETIME", "TIMESTAMP"]),
            family("Boolean", &["BOOLEAN"]),
        ];
        TYPES
    }

    async fn maintain(&self, _database: &str, table: &str, operation: &str) -> Result<Vec<String>> {
        let table = self.escape_identifier(table);
        let sql = match operation {
            "ANALYZE" => format!("ANALYZE {table}"),
            // Works on the whole file.
            "VACUUM" => "VACUUM".into(),
            "REINDEX" => format!("REINDEX {table}"),
            "CHECK" => "PRAGMA integrity_check".into(),
            other => return Err(Error::Invalid(format!("unknown operation: {other}"))),
        };
        self.with(move |conn| {
            Ok(rows(conn, &sql, &[])?
                .iter()
                .map(|r| text(r.first()))
                .collect())
        })
        .await
    }
}
