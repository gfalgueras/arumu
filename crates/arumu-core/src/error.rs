#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The server rejected a statement or the login.
    #[error("{message} (error {code})")]
    Server { code: u16, message: String },
    /// Network or protocol failure.
    /// The server rejected the user or password.
    #[error("{0}")]
    Auth(String),
    /// An error from a server or file that reports no numeric code.
    #[error("{0}")]
    Database(String),
    #[error("connection failed: {0}")]
    Connection(String),
    #[error("{0}")]
    Invalid(String),
    /// A statement or a connection took longer than the limit, in seconds.
    #[error("it took more than {0} s and was stopped")]
    Timeout(u64),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Whether the login was refused, so that asking again may help.
    pub fn is_auth(&self) -> bool {
        matches!(self, Error::Auth(_) | Error::Server { code: 1045, .. })
    }
}

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
        Error::Database(err.to_string())
    }
}

impl From<tokio_postgres::Error> for Error {
    fn from(err: tokio_postgres::Error) -> Self {
        use tokio_postgres::error::SqlState;
        match err.as_db_error() {
            Some(db) if *db.code() == SqlState::INVALID_PASSWORD => {
                Error::Auth(db.message().to_owned())
            }
            Some(db) => {
                let detail = db.detail().map_or(String::new(), |d| format!("\n{d}"));
                Error::Database(format!(
                    "{} (error {}){detail}",
                    db.message(),
                    db.code().code()
                ))
            }
            // The library only names the failing step; the cause says why.
            None => {
                let cause = std::error::Error::source(&err).map(|e| format!(": {e}"));
                Error::Connection(format!("{err}{}", cause.unwrap_or_default()))
            }
        }
    }
}

impl From<mysql_async::Error> for Error {
    fn from(err: mysql_async::Error) -> Self {
        match err {
            mysql_async::Error::Server(e) => Error::Server {
                code: e.code,
                message: e.message,
            },
            other => Error::Connection(other.to_string()),
        }
    }
}
