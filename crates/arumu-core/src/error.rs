#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The server rejected a statement or the login.
    #[error("{message} (error {code})")]
    Server { code: u16, message: String },
    /// Network or protocol failure.
    #[error("connection failed: {0}")]
    Connection(String),
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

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
