//! Table structure, bulk loading and server administration.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::accounts::{Account, AccountChange};
use crate::sql::{Syntax, objects};
use crate::{DbObject, Dialect, Error, Result, Rows, Value};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnInfo {
    pub name: String,
    /// Full declared type, e.g. `int unsigned` or `varchar(255)`.
    pub column_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    /// An SQL expression (`'abc'`, `0`, `NULL`, `CURRENT_TIMESTAMP`), or
    /// `None` if the column has no default.
    pub default: Option<String>,
    pub extra: String,
    pub comment: String,
    pub collation: Option<String>,
    /// Expression of a generated column, and whether it is stored.
    pub generated: Option<(String, bool)>,
}

/// Column types of one family, as an engine offers them.
/// A collation, and the character set it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collation {
    pub charset: String,
    pub name: String,
    /// What its character set uses when none is named.
    pub is_default: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct TypeFamily {
    pub name: &'static str,
    pub types: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IndexKind {
    Primary,
    Unique,
    #[default]
    Index,
    Fulltext,
    Spatial,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub kind: IndexKind,
    /// `BTREE`, `HASH`… or empty for what the engine does by default.
    pub method: String,
    /// How many characters of each column are indexed, parallel to `columns`; may be shorter,
    /// and `None` is the whole value.
    pub lengths: Vec<Option<u32>>,
    /// Which of the columns are sorted from the greatest, parallel to `columns`; may be shorter.
    pub descending: Vec<bool>,
}

/// One partition of a table (or one subpartition, named `partition / subpartition`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartitionInfo {
    pub name: String,
    /// `RANGE`, `LIST`, `HASH`…
    pub method: String,
    /// What the table is split by.
    pub expression: String,
    /// The values that fall in the partition.
    pub bounds: String,
    pub rows: Option<u64>,
    pub size_bytes: Option<u64>,
}

/// The statements that made a table, its indexes and its triggers, for engines that rebuild a
/// table to change it.
#[derive(Debug, Clone, Default)]
pub struct Definition {
    pub table: String,
    pub indexes: Vec<String>,
    pub triggers: Vec<String>,
}

/// A table as it is when a change is to be made to it.
#[derive(Debug, Clone, Default)]
pub struct TableState {
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<ForeignKey>,
    pub definition: Definition,
}

impl IndexInfo {
    /// Whether both are the same index: what the engine reports and what a form builds may
    /// differ in how much they say about the lengths and the order.
    pub fn same_as(&self, other: &IndexInfo) -> bool {
        let at = |list: &[Option<u32>], i: usize| list.get(i).copied().flatten();
        let desc = |list: &[bool], i: usize| list.get(i).copied().unwrap_or(false);
        self.name == other.name
            && self.columns == other.columns
            && self.kind == other.kind
            && self.method.eq_ignore_ascii_case(&other.method)
            && (0..self.columns.len()).all(|i| {
                at(&self.lengths, i) == at(&other.lengths, i)
                    && desc(&self.descending, i) == desc(&other.descending, i)
            })
    }
}

/// The columns of an index as `CREATE INDEX` writes them: `a(10) DESC, b`. Prefix lengths are
/// only written where the engine takes them.
pub(crate) fn index_columns<D: Dialect + ?Sized>(
    dialect: &D,
    index: &IndexInfo,
    prefixes: bool,
) -> String {
    let parts: Vec<String> = index
        .columns
        .iter()
        .enumerate()
        .map(|(at, column)| {
            let mut part = dialect.escape_identifier(column);
            if prefixes && let Some(Some(length)) = index.lengths.get(at) {
                part += &format!("({length})");
            }
            if index.descending.get(at).copied().unwrap_or(false) {
                part += " DESC";
            }
            part
        })
        .collect();
    parts.join(", ")
}

/// `USING method`, if the index has one and it is a plain word.
pub(crate) fn index_method(index: &IndexInfo) -> Result<String> {
    if index.method.is_empty() {
        return Ok(String::new());
    }
    if !index.method.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err(Error::Invalid(format!(
            "not an index method: {}",
            index.method
        )));
    }
    Ok(format!(" USING {}", index.method.to_ascii_uppercase()))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
    /// Empty for the engine's default.
    pub on_update: String,
    pub on_delete: String,
}

/// A rule every row of a table has to meet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckConstraint {
    /// Empty for the engine to name it.
    pub name: String,
    /// The condition, without the `CHECK ( )` around it.
    pub expression: String,
}

/// `ADD CONSTRAINT name CHECK (expression)`, the clause both MySQL and PostgreSQL take.
pub(crate) fn add_check_clause<D: Dialect + ?Sized>(
    dialect: &D,
    check: &CheckConstraint,
) -> Result<String> {
    let expression = check.expression.trim();
    if expression.is_empty() {
        return Err(Error::Invalid("a check needs a condition".into()));
    }
    let mut sql = String::from("ADD");
    if !check.name.trim().is_empty() {
        sql += &format!(
            " CONSTRAINT {}",
            dialect.escape_identifier(check.name.trim())
        );
    }
    Ok(sql + &format!(" CHECK ({expression})"))
}

pub const FOREIGN_KEY_RULES: [&str; 5] = [
    "CASCADE",
    "NO ACTION",
    "RESTRICT",
    "SET NULL",
    "SET DEFAULT",
];

/// The options of a table as a whole. `None` is what the engine does not have.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableOptions {
    pub engine: Option<String>,
    pub row_format: Option<String>,
    pub collation: Option<String>,
    pub comment: Option<String>,
    /// The next value of the counting column, where the table has one.
    pub auto_increment: Option<u64>,
}

/// The row formats MySQL knows, for choosing one.
pub const ROW_FORMATS: [&str; 6] = [
    "DEFAULT",
    "DYNAMIC",
    "COMPACT",
    "REDUNDANT",
    "COMPRESSED",
    "FIXED",
];

/// Where to put a column; engines that cannot reorder ignore it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Position {
    Unchanged,
    First,
    After(String),
}

/// One change to a table's structure.
#[derive(Debug, Clone)]
pub enum SchemaChange {
    AddColumn {
        column: ColumnInfo,
        position: Position,
    },
    ModifyColumn {
        old: ColumnInfo,
        column: ColumnInfo,
        position: Position,
    },
    DropColumn(String),
    AddIndex(IndexInfo),
    DropIndex(IndexInfo),
    AddForeignKey(ForeignKey),
    DropForeignKey(String),
    AddCheck(CheckConstraint),
    DropCheck(String),
    /// The options of the table, from what they were to what they will be.
    SetOptions {
        old: TableOptions,
        new: TableOptions,
    },
}

impl SchemaChange {
    /// Alters the checks of a table as this change would.
    pub fn preview_checks(&self, checks: &mut Vec<CheckConstraint>) {
        match self {
            SchemaChange::AddCheck(check) => checks.push(check.clone()),
            SchemaChange::DropCheck(name) => checks.retain(|c| c.name != *name),
            _ => {}
        }
    }

    /// Alters a description of a table as this change would alter the table,
    /// so that several changes can be prepared before any of them is run.
    pub fn preview(
        &self,
        columns: &mut Vec<ColumnInfo>,
        indexes: &mut Vec<IndexInfo>,
        foreign_keys: &mut Vec<ForeignKey>,
    ) {
        match self {
            SchemaChange::AddColumn { column, position } => {
                let at = place(columns, position).unwrap_or(columns.len());
                columns.insert(at, column.clone());
            }
            SchemaChange::ModifyColumn {
                old,
                column,
                position,
            } => {
                let Some(from) = columns.iter().position(|c| c.name == old.name) else {
                    return;
                };
                let primary_key = columns.remove(from).primary_key;
                let at = place(columns, position).unwrap_or(from);
                let column = ColumnInfo {
                    primary_key,
                    ..column.clone()
                };
                columns.insert(at, column.clone());
                let used = indexes.iter_mut().flat_map(|i| &mut i.columns);
                let used = used.chain(foreign_keys.iter_mut().flat_map(|k| &mut k.columns));
                for name in used.filter(|name| **name == old.name) {
                    name.clone_from(&column.name);
                }
            }
            SchemaChange::DropColumn(name) => {
                columns.retain(|c| c.name != *name);
                for index in indexes.iter_mut() {
                    index.columns.retain(|c| c != name);
                }
                indexes.retain(|i| !i.columns.is_empty());
            }
            SchemaChange::AddIndex(index) => indexes.push(index.clone()),
            SchemaChange::DropIndex(index) => indexes.retain(|i| i.name != index.name),
            SchemaChange::AddForeignKey(key) => foreign_keys.push(key.clone()),
            SchemaChange::DropForeignKey(name) => foreign_keys.retain(|k| k.name != *name),
            // Not part of the description of columns, indexes and keys.
            SchemaChange::SetOptions { .. }
            | SchemaChange::AddCheck(_)
            | SchemaChange::DropCheck(_) => {}
        }
    }
}

/// The index `position` stands for, or `None` to leave the choice to the caller.
fn place(columns: &[ColumnInfo], position: &Position) -> Option<usize> {
    match position {
        Position::Unchanged => None,
        Position::First => Some(0),
        Position::After(name) => columns.iter().position(|c| c.name == *name).map(|i| i + 1),
    }
}

/// How to stop the script that is running.
#[derive(Clone)]
pub(crate) enum Cancellation {
    /// Ask the server to stop the connection with this id.
    Server(u64),
    Interrupt(Arc<dyn Fn() + Send + Sync>),
}

/// What a script running and the one that watches it tell each other.
#[derive(Default)]
pub(crate) struct Progress {
    done: AtomicUsize,
    keep_going: AtomicBool,
    cancelled: AtomicBool,
}

impl Progress {
    /// Called by an engine after each statement, whether it worked or not.
    pub(crate) fn advance(&self) {
        self.done.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether the script ends after a statement: when it was cancelled, or when it failed and
    /// the script is not to go on after errors.
    pub(crate) fn stops_after(&self, failed: bool) -> bool {
        self.cancelled.load(Ordering::Relaxed)
            || (failed && !self.keep_going.load(Ordering::Relaxed))
    }
}

/// Identifies a running script, so that it can be cancelled; counts the statements it has
/// finished, so that progress can be shown; and says whether it goes on after a statement fails.
#[derive(Default)]
pub struct CancelHandle(Mutex<Option<Cancellation>>, Arc<Progress>);

impl CancelHandle {
    /// For a thread that cannot borrow the handle.
    pub(crate) fn progress(&self) -> Arc<Progress> {
        self.1.clone()
    }

    /// Makes the script run the statements after one that fails, instead of stopping there.
    pub fn keep_going(&self, on: bool) {
        self.1.keep_going.store(on, Ordering::Relaxed);
    }

    /// Ends the script after the statement it is on. Called by a driver's `cancel`.
    pub(crate) fn mark_cancelled(&self) {
        self.1.cancelled.store(true, Ordering::Relaxed);
    }

    /// How many statements have finished.
    pub fn done(&self) -> usize {
        self.1.done.load(Ordering::Relaxed)
    }

    pub(crate) fn set(&self, cancellation: Option<Cancellation>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = cancellation;
    }

    /// `None` when nothing is running.
    pub(crate) fn get(&self) -> Option<Cancellation> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
pub trait Admin: Dialect + Send + Sync {
    async fn indexes(&self, database: &str, table: &str) -> Result<Vec<IndexInfo>>;
    async fn foreign_keys(&self, database: &str, table: &str) -> Result<Vec<ForeignKey>>;
    /// The checks of a table; empty where the engine has none to show.
    async fn checks(&self, database: &str, table: &str) -> Result<Vec<CheckConstraint>>;
    /// Whether checks can be added and dropped.
    fn supports_checks(&self) -> bool;
    /// The partitions of the table, none if it is not partitioned or the engine has none.
    async fn partitions(&self, _database: &str, _table: &str) -> Result<Vec<PartitionInfo>> {
        Ok(Vec::new())
    }
    /// Whether the server has accounts to manage.
    fn supports_accounts(&self) -> bool {
        false
    }
    async fn accounts(&self) -> Result<Vec<Account>> {
        Ok(Vec::new())
    }
    /// What can be granted at `scope`: `""` for the whole server or the role itself, else a database.
    fn privilege_names(&self, _scope: &str) -> &'static [&'static str] {
        &[]
    }
    /// What `account` holds at `scope`.
    async fn privileges(&self, _account: &Account, _scope: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    /// The statements that make `change`, which are shown before they are run.
    fn account_change_sql(&self, _change: &AccountChange) -> Result<Vec<String>> {
        Err(Error::Invalid(
            "this server has no accounts to manage".into(),
        ))
    }
    /// The methods an index can be made with, besides the default.
    fn index_methods(&self) -> &'static [&'static str] {
        &[]
    }
    /// Whether an index can cover only the first characters of a column.
    fn supports_index_prefix(&self) -> bool {
        false
    }
    async fn create_statement(&self, database: &str, table: &str) -> Result<String>;
    /// What a rebuild of the table needs to know besides its columns, indexes and keys.
    async fn definition(&self, _database: &str, _table: &str) -> Result<Definition> {
        Ok(Definition::default())
    }
    /// Like [`Admin::schema_change_sql`] for a table in the state given, which an engine that
    /// has to build the table again to make some changes needs.
    fn schema_change_sql_for(
        &self,
        database: &str,
        table: &str,
        change: &SchemaChange,
        _state: &TableState,
    ) -> Result<Vec<String>> {
        self.schema_change_sql(database, table, change)
    }
    /// `statements` as one transaction.
    fn atomic_script(&self, statements: Vec<String>) -> Vec<String> {
        let mut script = vec!["BEGIN".to_owned()];
        script.extend(statements);
        script.push("COMMIT".into());
        script
    }
    /// The statements that make `change`. What the user is shown is exactly
    /// what [`crate::Driver::execute`] is then given.
    fn schema_change_sql(
        &self,
        database: &str,
        table: &str,
        change: &SchemaChange,
    ) -> Result<Vec<String>>;
    /// Table names and their columns, for completion.
    async fn completions(&self, database: &str) -> Result<Vec<(String, Vec<String>)>>;
    /// All or nothing. Returns the number of rows inserted.
    async fn insert_rows(
        &self,
        database: &str,
        table: &str,
        columns: &[String],
        rows: &[Vec<Value>],
    ) -> Result<u64>;
    /// Stops the statement the handle's script is running, if any.
    async fn cancel(&self, handle: &CancelHandle) -> Result<()>;
    async fn processes(&self) -> Result<Rows>;
    async fn kill_process(&self, id: u64) -> Result<()>;
    /// What each table and view of a database is: name, kind, rows, size, engine, dates and
    /// comment, as far as the engine tells.
    async fn table_details(&self, database: &str) -> Result<Rows>;
    /// What the server says about itself: version, user, port and the like, as name and value.
    async fn server_info(&self) -> Result<Vec<(String, String)>>;
    /// How often each kind of command ran since the server started, as name and "count · share".
    async fn command_statistics(&self) -> Result<Vec<(String, String)>>;
    /// Settings, then runtime counters.
    async fn variables(&self) -> Result<(Rows, Rows)>;
    fn maintenance_operations(&self) -> &'static [&'static str];
    /// The types a column can be given, by family, for the type picker.
    fn column_types(&self) -> &'static [TypeFamily];
    /// Whether integer and real columns can be `unsigned`.
    fn supports_unsigned(&self) -> bool {
        false
    }
    /// The views, routines, triggers and events of a database. Tables are not among them.
    async fn objects(&self, database: &str) -> Result<Vec<DbObject>>;
    /// The statement that creates a view, routine, trigger or event.
    async fn object_definition(&self, database: &str, object: &DbObject) -> Result<String>;
    fn drop_object_sql(&self, database: &str, object: &DbObject) -> Result<String> {
        objects::drop_object(self, database, object)
    }
    /// Whether databases can be created and dropped: not so in a SQLite file.
    fn can_manage_databases(&self) -> bool {
        self.syntax() != Syntax::Sqlite
    }
    /// The collations of the server, for choosing one. Empty where there is nothing to choose.
    async fn collations(&self) -> Result<Vec<Collation>> {
        Ok(Vec::new())
    }
    fn create_database_sql(
        &self,
        name: &str,
        charset: Option<&str>,
        collation: Option<&str>,
    ) -> Result<String> {
        objects::create_database(self, name, charset, collation)
    }
    /// Whether the character set or collation of a database can be changed.
    fn can_alter_database(&self) -> bool {
        self.syntax() == Syntax::MySql
    }
    /// The options of a table, or `None` where the engine has none to change.
    async fn table_options(&self, _database: &str, _table: &str) -> Result<Option<TableOptions>> {
        Ok(None)
    }
    /// The storage engines a table can be given. Empty where there is nothing to choose.
    async fn engines(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    /// The collation a database gives its new tables, where the engine has one.
    async fn database_collation(&self, _database: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn alter_database_sql(
        &self,
        name: &str,
        charset: Option<&str>,
        collation: Option<&str>,
    ) -> Result<String> {
        objects::alter_database(self, name, charset, collation)
    }
    fn drop_database_sql(&self, name: &str) -> Result<String> {
        objects::drop_database(self, name)
    }
    /// A new table with a counting `id` key, to add columns to.
    fn create_table_sql(&self, database: &str, table: &str) -> Result<String> {
        objects::create_table(self, database, table)
    }
    /// A statement over a table to start from, written with the table's own columns.
    fn template_sql(
        &self,
        template: objects::Template,
        database: &str,
        table: &str,
        columns: &[ColumnInfo],
    ) -> String {
        objects::template(self, template, database, table, columns)
    }
    fn drop_table_sql(&self, database: &str, table: &str) -> Result<String> {
        objects::drop_table(self, database, table)
    }
    fn truncate_table_sql(&self, database: &str, table: &str) -> Result<Vec<String>> {
        objects::truncate_table(self, database, table)
    }
    fn rename_table_sql(&self, database: &str, table: &str, new_name: &str) -> Result<String> {
        objects::rename_table(self, database, table, new_name)
    }
    /// A copy of a table, with or without its rows. `create_sql` is what
    /// [`Admin::create_statement`] says of the original, which SQLite needs to copy it.
    fn copy_table_sql(
        &self,
        database: &str,
        table: &str,
        new_name: &str,
        with_data: bool,
        create_sql: &str,
    ) -> Result<Vec<String>> {
        objects::copy_table(self, database, table, new_name, with_data, create_sql)
    }
    /// Returns what the server answered, one line per message.
    async fn maintain(&self, database: &str, table: &str, operation: &str) -> Result<Vec<String>>;
}

/// `counts` without the zeros, the most frequent first, each with its share of the total.
pub(crate) fn shares(mut counts: Vec<(String, u64)>) -> Vec<(String, String)> {
    counts.retain(|(_, n)| *n > 0);
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total: u64 = counts.iter().map(|(_, n)| n).sum();
    counts
        .into_iter()
        .map(|(name, n)| {
            let share = n as f64 * 100. / total.max(1) as f64;
            (name, format!("{n} · {share:.1}%"))
        })
        .collect()
}

/// The columns of the first row of `rows`, as name and value.
pub(crate) fn first_row(rows: &Rows) -> Vec<(String, String)> {
    let Some(row) = rows.rows.first() else {
        return Vec::new();
    };
    rows.columns
        .iter()
        .zip(row)
        .filter_map(|(name, value)| match value {
            Value::Text(text) => Some((name.clone(), text.to_string())),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod share_tests {
    use super::shares;

    #[test]
    fn orders_by_count_and_gives_the_share() {
        let counts = vec![
            ("update".to_owned(), 1),
            ("select".to_owned(), 6),
            ("insert".to_owned(), 3),
            ("drop".to_owned(), 0),
        ];
        assert_eq!(
            shares(counts),
            [
                ("select".to_owned(), "6 · 60.0%".to_owned()),
                ("insert".to_owned(), "3 · 30.0%".to_owned()),
                ("update".to_owned(), "1 · 10.0%".to_owned()),
            ]
        );
        assert!(shares(Vec::new()).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_are_the_same_when_the_lengths_and_order_agree() {
        let base = IndexInfo {
            name: "i".into(),
            columns: vec!["a".into(), "b".into()],
            method: "BTREE".into(),
            ..Default::default()
        };
        let reported = IndexInfo {
            lengths: vec![None, None],
            descending: vec![false, false],
            method: "btree".into(),
            ..base.clone()
        };
        assert!(base.same_as(&reported));
        let longer = IndexInfo {
            lengths: vec![Some(10)],
            ..base.clone()
        };
        let backwards = IndexInfo {
            descending: vec![false, true],
            ..base.clone()
        };
        assert!(!base.same_as(&longer) && !base.same_as(&backwards));
    }

    #[test]
    fn previews_changes_in_order() {
        let column = |name: &str| ColumnInfo {
            name: name.into(),
            ..Default::default()
        };
        let mut id = column("id");
        id.primary_key = true;
        let mut columns = vec![id.clone(), column("name")];
        let mut indexes = vec![IndexInfo {
            name: "by_name".into(),
            columns: vec!["name".into()],
            kind: IndexKind::Index,
            ..Default::default()
        }];
        let mut keys = Vec::new();
        let changes = [
            SchemaChange::AddColumn {
                column: column("age"),
                position: Position::After("id".into()),
            },
            SchemaChange::ModifyColumn {
                old: column("name"),
                column: column("title"),
                position: Position::First,
            },
            SchemaChange::ModifyColumn {
                old: id,
                column: column("key"),
                position: Position::Unchanged,
            },
        ];
        for change in &changes {
            change.preview(&mut columns, &mut indexes, &mut keys);
        }
        let names: Vec<_> = columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["title", "key", "age"]);
        assert!(columns[1].primary_key);
        assert_eq!(indexes[0].columns, ["title"]);

        SchemaChange::DropColumn("title".into()).preview(&mut columns, &mut indexes, &mut keys);
        assert!(indexes.is_empty());
    }
}
