#[derive(Debug, Clone, Default)]
pub struct ConnectionConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableInfo {
    pub name: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnInfo {
    pub name: String,
    /// Full declared type, e.g. `int unsigned` or `varchar(255)`.
    pub column_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    pub default: Option<String>,
    pub extra: String,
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
