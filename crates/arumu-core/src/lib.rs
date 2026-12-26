//! Everything Arumu does that is not drawing: database access, SQL building and
//! the files in `~/.arumu`. Has no UI dependencies, so it is testable headless.

pub mod accounts;
pub mod admin;
pub mod bulk;
pub mod compare;
pub mod driver;
pub mod error;
pub mod format;
pub mod log;
pub mod mysql;
pub mod postgres;
pub mod search;
pub mod sql;
pub mod sqlite;
pub mod storage;
pub mod timeout;
pub mod tls;
pub mod transfer;
pub mod tunnel;
pub mod types;
pub mod xlsx;

pub use accounts::{Account, AccountChange};
pub use admin::{
    Admin, CancelHandle, CheckConstraint, Collation, ColumnInfo, Definition, ForeignKey, IndexInfo,
    IndexKind, PartitionInfo, Position, SchemaChange, TableOptions, TableState, TypeFamily,
};
pub use driver::{Connection, Dialect, Driver, connect};
pub use error::{Error, Result};
pub use types::*;
