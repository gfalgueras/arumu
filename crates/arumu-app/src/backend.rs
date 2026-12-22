//! Database and keyring calls run on a Tokio runtime so that the UI thread
//! never blocks; their futures can be awaited from GPUI tasks.

use std::future::Future;
use std::sync::LazyLock;

use arumu_core::{Error, Result};
use tokio::runtime::Runtime;

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("cannot start the async runtime")
});

const KEYRING_SERVICE: &str = "arumu";

pub async fn run<T, F>(future: F) -> Result<T>
where
    T: Send + 'static,
    F: Future<Output = Result<T>> + Send + 'static,
{
    match RUNTIME.spawn(future).await {
        Ok(result) => result,
        Err(error) => Err(Error::Invalid(error.to_string())),
    }
}

/// `None` if there is no stored password or no usable keyring.
pub async fn password(connection: String) -> Option<String> {
    RUNTIME
        .spawn_blocking(move || {
            keyring::Entry::new(KEYRING_SERVICE, &connection)
                .ok()?
                .get_password()
                .ok()
        })
        .await
        .ok()
        .flatten()
}

/// Removes the stored password for a connection. Deleting an entry that does
/// not exist is not an error, so callers never see a `NoEntry` failure.
pub async fn delete_password(connection: String) -> Result<()> {
    let removed = RUNTIME.spawn_blocking(move || {
        keyring::Entry::new(KEYRING_SERVICE, &connection).and_then(|entry| {
            match entry.delete_credential() {
                Ok(()) => Ok(()),
                Err(keyring::Error::NoEntry) => Ok(()),
                Err(error) => Err(error),
            }
        })
    });
    match removed.await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(Error::Invalid(error.to_string())),
        Err(error) => Err(Error::Invalid(error.to_string())),
    }
}

pub async fn set_password(connection: String, password: String) -> Result<()> {
    let stored = RUNTIME.spawn_blocking(move || {
        keyring::Entry::new(KEYRING_SERVICE, &connection)?.set_password(&password)
    });
    match stored.await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(Error::Invalid(error.to_string())),
        Err(error) => Err(Error::Invalid(error.to_string())),
    }
}
