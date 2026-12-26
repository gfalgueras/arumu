use async_trait::async_trait;

use std::sync::Arc;

use crate::mysql::MySqlDriver;
use crate::postgres::PostgresDriver;
use crate::sql::Syntax;
use crate::sqlite::SqliteDriver;
use crate::{
    Admin, CancelHandle, ColumnInfo, ConnectionConfig, Error, Result, RowEdit, StatementRun,
    TableInfo, TablePage, TableQuery,
};

/// How the application holds any connected server.
pub type Connection = Arc<dyn Driver>;

/// Connects with the engine a saved connection names: `mysql`, `mariadb`,
/// `postgres` or `sqlite`.
pub async fn connect(engine: &str, mut config: ConnectionConfig) -> Result<Connection> {
    // Through an SSH server: the connection goes to a port of this machine that leads there.
    if engine != "sqlite" && !config.ssh_host.trim().is_empty() {
        let tunnel = crate::tunnel::SshTunnel::open(&config).await?;
        config.host = "127.0.0.1".into();
        config.port = tunnel.port;
        config.tunnel = Some(std::sync::Arc::new(tunnel));
    }
    Ok(match engine {
        "mysql" | "mariadb" => Arc::new(MySqlDriver::connect(config).await?),
        "postgres" | "postgresql" => Arc::new(PostgresDriver::connect(config).await?),
        "sqlite" => Arc::new(SqliteDriver::connect(config).await?),
        other => return Err(Error::Invalid(format!("unsupported engine: {other}"))),
    })
}

/// The per-engine differences that SQL builders need.
pub trait Dialect {
    fn escape_identifier(&self, name: &str) -> String;
    /// For display only; values that are executed are always bound.
    fn escape_literal(&self, value: &str) -> String;
    /// Placeholder for the 0-based parameter `index`.
    fn placeholder(&self, index: usize) -> String;
    fn binary_literal(&self, bytes: &[u8]) -> String {
        format!("X'{}'", crate::transfer::hex(bytes))
    }
    /// How the engine's SQL is split into statements.
    fn syntax(&self) -> Syntax;
}

/// A connected server. Implementations manage their own connections.
#[async_trait]
pub trait Driver: Admin {
    async fn databases(&self) -> Result<Vec<String>>;
    async fn tables(&self, database: &str) -> Result<Vec<TableInfo>>;
    async fn columns(&self, database: &str, table: &str) -> Result<Vec<ColumnInfo>>;
    async fn table_data(&self, query: &TableQuery) -> Result<TablePage>;
    /// Runs the statements in order on one connection, so that transactions and
    /// session variables carry across them. Fails only if no connection could
    /// be opened. Stops at the first statement that fails, unless the handle was
    /// told to keep going, so the result may be shorter than `statements`.
    async fn execute(
        &self,
        database: Option<&str>,
        statements: &[String],
        cancel: &CancelHandle,
    ) -> Result<Vec<StatementRun>>;
    /// Returns the number of affected rows.
    async fn apply_row_edit(&self, database: &str, table: &str, edit: &RowEdit) -> Result<u64>;
    fn preview_row_edit(&self, database: &str, table: &str, edit: &RowEdit) -> Result<String>;
    async fn close(&self);
}
