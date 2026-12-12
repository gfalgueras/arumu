//! Everything Arumu does that is not drawing: database access, SQL building and
//! the files in `~/.arumu`. Has no UI dependencies, so it is testable headless.

pub mod driver;
pub mod error;
pub mod mysql;
pub mod sql;
pub mod storage;
pub mod types;

pub use driver::{Dialect, Driver};
pub use error::{Error, Result};
pub use types::*;
