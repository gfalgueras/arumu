/// Whether and how a connection is encrypted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SslMode {
    /// Not at all (PostgreSQL may still agree to it, as it does by default).
    #[default]
    Off,
    /// Encrypted, without checking who the server is.
    Encrypted,
    /// Encrypted, and the certificate of the server must be one that is trusted.
    Verified,
}

impl SslMode {
    /// The word the connections file uses.
    pub fn word(self) -> &'static str {
        match self {
            SslMode::Off => "off",
            SslMode::Encrypted => "encrypted",
            SslMode::Verified => "verified",
        }
    }

    pub fn from_word(word: &str) -> Self {
        match word {
            "encrypted" => SslMode::Encrypted,
            "verified" => SslMode::Verified,
            _ => SslMode::Off,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConnectionConfig {
    /// The database file, for engines that have no server.
    pub file_path: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: Option<String>,
    /// Seconds to wait for the server when connecting; zero for the usual ten.
    pub connect_timeout: u64,
    /// Seconds a statement may take before it is stopped; zero for no limit.
    pub query_timeout: u64,
    /// Statements run on each connection as it opens.
    pub startup: String,
    pub ssl: SslMode,
    /// A file of certificates to trust, besides the system's, for [`SslMode::Verified`].
    pub ssl_ca: String,
    /// Compress what is sent (MySQL).
    pub compress: bool,
    /// The SSH server to go through, when there is one; the rest says how to log in.
    pub ssh_host: String,
    pub ssh_port: u16,
    pub ssh_user: String,
    /// A private key file; empty to use the agent and the usual keys.
    pub ssh_key: String,
    /// The file of the SSH servers known; empty for the user's own.
    pub ssh_known_hosts: String,
    /// Keeps the tunnel open for as long as the connection is.
    pub tunnel: Option<std::sync::Arc<crate::tunnel::SshTunnel>>,
}

/// One cell. Text is whatever the server sends over the text protocol, so dates
/// and decimals are never reinterpreted on the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Null,
    Text(Box<str>),
    Binary(Box<[u8]>),
}

impl Value {
    pub fn text(s: impl Into<Box<str>>) -> Self {
        Value::Text(s.into())
    }
}

/// What else a database holds besides its tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectKind {
    View,
    Procedure,
    Function,
    Trigger,
    Event,
}

impl ObjectKind {
    /// The word that names it in `DROP` and `SHOW CREATE`.
    pub fn keyword(self) -> &'static str {
        match self {
            ObjectKind::View => "VIEW",
            ObjectKind::Procedure => "PROCEDURE",
            ObjectKind::Function => "FUNCTION",
            ObjectKind::Trigger => "TRIGGER",
            ObjectKind::Event => "EVENT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbObject {
    pub kind: ObjectKind,
    pub name: String,
    /// The table a trigger is on, or the argument types that tell apart two functions of one
    /// name (PostgreSQL).
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableInfo {
    pub name: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sort {
    pub column: String,
    pub direction: SortDirection,
}

#[derive(Debug, Clone)]
pub struct TableQuery {
    pub database: String,
    pub table: String,
    pub limit: u64,
    pub offset: u64,
    pub sort: Vec<Sort>,
    /// Raw `WHERE` SQL or free text; see [`crate::sql::parse_filter`].
    pub filter: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// More rows existed than were kept.
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct TablePage {
    pub data: Rows,
    /// Rows matching the filter, across all pages.
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryOutput {
    Rows(Rows),
    Done {
        affected_rows: u64,
        last_insert_id: Option<u64>,
    },
}

/// One statement of a script, once it has run.
#[derive(Debug)]
pub struct StatementRun {
    pub duration: std::time::Duration,
    pub outcome: crate::Result<Vec<QueryOutput>>,
}

/// What the user typed into a cell: a literal to bind, or SQL to pass through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellValue {
    Value(Value),
    Expr(String),
}

/// One row-level edit from the data grid, keyed by primary key.
#[derive(Debug, Clone)]
pub enum RowEdit {
    Update {
        key: Vec<(String, Value)>,
        column: String,
        value: CellValue,
    },
    Delete {
        key: Vec<(String, Value)>,
    },
    Insert {
        values: Vec<(String, CellValue)>,
    },
}
