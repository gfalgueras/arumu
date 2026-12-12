//! Table structure, bulk loading and server administration.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::{Dialect, Result, Rows, Value};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnInfo {
    pub name: String,
    /// Full declared type, e.g. `int unsigned` or `varchar(255)`.
    pub column_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    /// An SQL expression (`'abc'`, `0`, `NULL`, `CURRENT_TIMESTAMP`), or
    /// `None` if the column has no default.
    pub default: Option<String>,
    pub extra: String,
    pub comment: String,
    pub collation: Option<String>,
    /// Expression of a generated column, and whether it is stored.
    pub generated: Option<(String, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexKind {
    Primary,
    Unique,
    Index,
    Fulltext,
    Spatial,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub kind: IndexKind,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
    /// Empty for the engine's default.
    pub on_update: String,
    pub on_delete: String,
}

pub const FOREIGN_KEY_RULES: [&str; 5] = [
    "CASCADE",
    "NO ACTION",
    "RESTRICT",
    "SET NULL",
    "SET DEFAULT",
];

/// Where to put a column; engines that cannot reorder ignore it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Position {
    Unchanged,
    First,
    After(String),
}

/// One change to a table's structure.
#[derive(Debug, Clone)]
pub enum SchemaChange {
    AddColumn {
        column: ColumnInfo,
        position: Position,
    },
    ModifyColumn {
        old: ColumnInfo,
        column: ColumnInfo,
        position: Position,
    },
    DropColumn(String),
    AddIndex(IndexInfo),
    DropIndex(IndexInfo),
    AddForeignKey(ForeignKey),
    DropForeignKey(String),
}

/// How to stop the script that is running.
#[derive(Clone)]
pub(crate) enum Cancellation {
    /// Ask the server to stop the connection with this id.
    Server(u64),
    Interrupt(Arc<dyn Fn() + Send + Sync>),
}

/// Identifies a running script, so that it can be cancelled.
#[derive(Default)]
pub struct CancelHandle(Mutex<Option<Cancellation>>);

impl CancelHandle {
    pub(crate) fn set(&self, cancellation: Option<Cancellation>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = cancellation;
    }

    /// `None` when nothing is running.
    pub(crate) fn get(&self) -> Option<Cancellation> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
pub trait Admin: Dialect + Send + Sync {
    async fn indexes(&self, database: &str, table: &str) -> Result<Vec<IndexInfo>>;
    async fn foreign_keys(&self, database: &str, table: &str) -> Result<Vec<ForeignKey>>;
    async fn create_statement(&self, database: &str, table: &str) -> Result<String>;
    /// The statements that make `change`. What the user is shown is exactly
    /// what [`crate::Driver::execute`] is then given.
    fn schema_change_sql(
        &self,
        database: &str,
        table: &str,
        change: &SchemaChange,
    ) -> Result<Vec<String>>;
    /// Table names and their columns, for completion.
    async fn completions(&self, database: &str) -> Result<Vec<(String, Vec<String>)>>;
    /// All or nothing. Returns the number of rows inserted.
    async fn insert_rows(
        &self,
        database: &str,
        table: &str,
        columns: &[String],
        rows: &[Vec<Value>],
    ) -> Result<u64>;
    /// Stops the statement the handle's script is running, if any.
    async fn cancel(&self, handle: &CancelHandle) -> Result<()>;
    async fn processes(&self) -> Result<Rows>;
    async fn kill_process(&self, id: u64) -> Result<()>;
    /// Settings, then runtime counters.
    async fn variables(&self) -> Result<(Rows, Rows)>;
    fn maintenance_operations(&self) -> &'static [&'static str];
    /// Returns what the server answered, one line per message.
    async fn maintain(&self, database: &str, table: &str, operation: &str) -> Result<Vec<String>>;
}
