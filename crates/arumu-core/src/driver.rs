use async_trait::async_trait;

use crate::{ColumnInfo, Result, RowEdit, StatementRun, TableInfo, TablePage, TableQuery};

/// The per-engine differences that SQL builders need.
pub trait Dialect {
    fn escape_identifier(&self, name: &str) -> String;
    /// For display only; values that are executed are always bound.
    fn escape_literal(&self, value: &str) -> String;
    /// Placeholder for the 0-based parameter `index`.
    fn placeholder(&self, index: usize) -> String;
}

/// A connected server. Implementations manage their own connections.
#[async_trait]
pub trait Driver: Dialect + Send + Sync {
    async fn databases(&self) -> Result<Vec<String>>;
    async fn tables(&self, database: &str) -> Result<Vec<TableInfo>>;
    async fn columns(&self, database: &str, table: &str) -> Result<Vec<ColumnInfo>>;
    async fn table_data(&self, query: &TableQuery) -> Result<TablePage>;
    /// Runs the statements in order on one connection, so that transactions and
    /// session variables carry across them. Fails only if no connection could
    /// be opened. Stops at the first statement that fails, so the result may be
    /// shorter than `statements`.
    async fn execute(
        &self,
        database: Option<&str>,
        statements: &[String],
    ) -> Result<Vec<StatementRun>>;
    /// Returns the number of affected rows.
    async fn apply_row_edit(&self, database: &str, table: &str, edit: &RowEdit) -> Result<u64>;
    fn preview_row_edit(&self, database: &str, table: &str, edit: &RowEdit) -> Result<String>;
    async fn close(&self);
}
