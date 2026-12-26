//! Time limits of a connection.

use std::future::Future;
use std::time::Duration;

use crate::{Error, Result};

/// How long to wait for a server to answer when the connection says nothing.
pub const CONNECT_SECONDS: u64 = 10;

/// The statements of a startup script, one by one, for the engine of `syntax`.
pub fn startup_statements(script: &str, syntax: crate::sql::Syntax) -> Vec<String> {
    crate::sql::split_statements(script, syntax)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Waits for `work`, but no longer than `seconds`; zero waits without end.
pub async fn within<T>(seconds: u64, work: impl Future<Output = Result<T>>) -> Result<T> {
    if seconds == 0 {
        return work.await;
    }
    match tokio::time::timeout(Duration::from_secs(seconds), work).await {
        Ok(outcome) => outcome,
        Err(_) => Err(Error::Timeout(seconds)),
    }
}
