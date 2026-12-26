//! Structure and server administration for MySQL and MariaDB.

use std::collections::BTreeMap;
use std::time::Instant;

use async_trait::async_trait;
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Params, Row};

use super::{MySqlDriver, optional_string, string, to_rows};
use crate::PartitionInfo;
use crate::accounts::{Account, AccountChange, checked, held_in_grants};
use crate::admin::{
    Cancellation, Collation, FOREIGN_KEY_RULES, TableOptions, TypeFamily, add_check_clause,
    first_row, index_columns, index_method, shares,
};
use crate::sql::objects;
use crate::{
    Admin, CancelHandle, CheckConstraint, ColumnInfo, DbObject, Dialect, Error, ForeignKey,
    IndexInfo, IndexKind, ObjectKind, Position, Result, Rows, SchemaChange, Value, log,
};

/// Keeps multi-row INSERTs well under every server's parameter limit.
const INSERT_PARAMETERS: usize = 1000;

impl MySqlDriver {
    async fn text_rows(&self, sql: &str) -> Result<Rows> {
        let started = Instant::now();
        let mut conn = self.conn(None).await?;
        let read = async {
            let mut result = conn.query_iter(sql).await?;
            let columns = result.columns();
            let rows: Vec<Row> = result.collect().await?;
            result.drop_result().await?;
            Ok::<_, Error>(to_rows(columns.as_deref().unwrap_or(&[]), rows))
        };
        let outcome = read.await;
        log::record(
            sql,
            started.elapsed(),
            outcome.as_ref().err().map(Error::to_string),
        );
        outcome
    }

    fn column_definition(&self, column: &ColumnInfo) -> Result<String> {
        if column.name.trim().is_empty() || column.column_type.trim().is_empty() {
            return Err(Error::Invalid("a column needs a name and a type".into()));
        }
        let mut sql = format!(
            "{} {}",
            self.escape_identifier(&column.name),
            column.column_type.trim()
        );
        if let Some(collation) = column.collation.as_deref().filter(|c| !c.is_empty()) {
            if !collation
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Err(Error::Invalid(format!("invalid collation: {collation}")));
            }
            sql += &format!(" COLLATE {collation}");
        }
        if let Some((expression, stored)) = &column.generated {
            let kind = if *stored { "STORED" } else { "VIRTUAL" };
            sql += &format!(" GENERATED ALWAYS AS ({expression}) {kind}");
        } else {
            sql += if column.nullable {
                " NULL"
            } else {
                " NOT NULL"
            };
            let default = column
                .default
                .as_deref()
                .map(str::trim)
                .filter(|d| !d.is_empty());
            if let Some(default) =
                default.filter(|d| column.nullable || !d.eq_ignore_ascii_case("NULL"))
            {
                sql += &format!(" DEFAULT {default}");
            }
            let extra = column.extra.to_ascii_lowercase();
            if extra.contains("auto_increment") {
                sql += " AUTO_INCREMENT";
            }
            if let Some(at) = extra.find("on update ") {
                sql += &format!(" ON UPDATE {}", column.extra[at + 10..].trim());
            }
        }
        if !column.comment.is_empty() {
            sql += &format!(" COMMENT {}", self.escape_literal(&column.comment));
        }
        Ok(sql)
    }

    fn position(&self, position: &Position) -> String {
        match position {
            Position::Unchanged => String::new(),
            Position::First => " FIRST".into(),
            Position::After(name) => format!(" AFTER {}", self.escape_identifier(name)),
        }
    }

    fn identifiers(&self, names: &[String]) -> String {
        let escaped: Vec<String> = names.iter().map(|n| self.escape_identifier(n)).collect();
        escaped.join(", ")
    }

    /// Turns `COLUMN_DEFAULT` into the SQL expression it stands for.
    fn default_expression(
        &self,
        raw: Option<String>,
        extra: &str,
        nullable: bool,
    ) -> Option<String> {
        // MariaDB already reports an expression, `NULL` included.
        if self.mariadb {
            return raw;
        }
        match raw {
            None => nullable.then(|| "NULL".into()),
            Some(value) if value.starts_with("CURRENT_TIMESTAMP") => Some(value),
            Some(value) if extra.contains("DEFAULT_GENERATED") => Some(format!("({value})")),
            Some(value) => Some(self.escape_literal(&value)),
        }
    }

    pub(super) async fn read_columns(
        &self,
        database: &str,
        table: &str,
    ) -> Result<Vec<ColumnInfo>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_KEY, COLUMN_DEFAULT, EXTRA, \
                 COLUMN_COMMENT, COLLATION_NAME, GENERATION_EXPRESSION \
                 FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? \
                 ORDER BY ORDINAL_POSITION",
                (database, table),
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let mut v = r.unwrap().into_iter();
                let name = string(&mut v);
                let column_type = string(&mut v);
                let nullable = string(&mut v) == "YES";
                let primary_key = string(&mut v) == "PRI";
                let default = optional_string(&mut v);
                let extra = string(&mut v);
                let comment = string(&mut v);
                let collation = optional_string(&mut v);
                let expression = optional_string(&mut v).filter(|e| !e.is_empty());
                let generated = expression.map(|e| {
                    let stored = extra.contains("STORED") || extra.contains("PERSISTENT");
                    // MySQL reports the quotes inside the expression escaped.
                    let e = if self.mariadb {
                        e
                    } else {
                        e.replace("\\'", "'")
                    };
                    (e, stored)
                });
                let default = self.default_expression(default, &extra, nullable);
                ColumnInfo {
                    name,
                    column_type,
                    nullable,
                    primary_key,
                    default,
                    extra,
                    comment,
                    collation,
                    generated,
                }
            })
            .collect())
    }

    async fn insert_batches(
        &self,
        conn: &mut Conn,
        target: &str,
        columns: &[String],
        rows: &[Vec<Value>],
    ) -> Result<()> {
        let tuple = format!("({})", vec!["?"; columns.len()].join(", "));
        for batch in rows.chunks((INSERT_PARAMETERS / columns.len()).max(1)) {
            let sql = format!(
                "INSERT INTO {target} ({}) VALUES {}",
                self.identifiers(columns),
                vec![tuple.as_str(); batch.len()].join(", ")
            );
            let params = batch
                .iter()
                .flatten()
                .cloned()
                .map(super::parameter)
                .collect();
            conn.exec_drop(sql, Params::Positional(params)).await?;
        }
        Ok(())
    }
}

/// What can be granted on the whole server, and on a database.
const MYSQL_GLOBAL_PRIVILEGES: &[&str] = &[
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "CREATE",
    "DROP",
    "REFERENCES",
    "INDEX",
    "ALTER",
    "CREATE TEMPORARY TABLES",
    "LOCK TABLES",
    "EXECUTE",
    "CREATE VIEW",
    "SHOW VIEW",
    "CREATE ROUTINE",
    "ALTER ROUTINE",
    "EVENT",
    "TRIGGER",
    "RELOAD",
    "SHUTDOWN",
    "PROCESS",
    "FILE",
    "SHOW DATABASES",
    "SUPER",
    "REPLICATION SLAVE",
    "REPLICATION CLIENT",
    "CREATE USER",
    "GRANT OPTION",
];
const MYSQL_DATABASE_PRIVILEGES: &[&str] = &[
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "CREATE",
    "DROP",
    "REFERENCES",
    "INDEX",
    "ALTER",
    "CREATE TEMPORARY TABLES",
    "LOCK TABLES",
    "EXECUTE",
    "CREATE VIEW",
    "SHOW VIEW",
    "CREATE ROUTINE",
    "ALTER ROUTINE",
    "EVENT",
    "TRIGGER",
    "GRANT OPTION",
];

impl MySqlDriver {
    /// `'name'@'host'`.
    fn account_name(&self, account: &Account) -> String {
        format!(
            "{}@{}",
            self.escape_literal(&account.name),
            self.escape_literal(if account.host.is_empty() {
                "%"
            } else {
                &account.host
            })
        )
    }
}

#[async_trait]
impl Admin for MySqlDriver {
    async fn indexes(&self, database: &str, table: &str) -> Result<Vec<IndexInfo>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT INDEX_NAME, COLUMN_NAME, NON_UNIQUE, INDEX_TYPE, SUB_PART, COLLATION \
                 FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? \
                 ORDER BY INDEX_NAME, SEQ_IN_INDEX",
                (database, table),
            )
            .await?;
        let mut indexes: Vec<IndexInfo> = Vec::new();
        for row in rows {
            let mut v = row.unwrap().into_iter();
            let (name, column) = (string(&mut v), string(&mut v));
            let (non_unique, method) = (string(&mut v), string(&mut v));
            let (length, order) = (string(&mut v), string(&mut v));
            let length = length.parse::<u32>().ok();
            let descending = order == "D";
            match indexes.iter_mut().find(|i| i.name == name) {
                Some(index) => {
                    index.columns.push(column);
                    index.lengths.push(length);
                    index.descending.push(descending);
                }
                None => {
                    let kind = match method.as_str() {
                        _ if name == "PRIMARY" => IndexKind::Primary,
                        "FULLTEXT" => IndexKind::Fulltext,
                        "SPATIAL" => IndexKind::Spatial,
                        _ if non_unique == "0" => IndexKind::Unique,
                        _ => IndexKind::Index,
                    };
                    indexes.push(IndexInfo {
                        name,
                        columns: vec![column],
                        // Full-text and spatial indexes have no choice of method.
                        method: if matches!(kind, IndexKind::Fulltext | IndexKind::Spatial) {
                            String::new()
                        } else {
                            method
                        },
                        kind,
                        lengths: vec![length],
                        descending: vec![descending],
                    });
                }
            }
        }
        Ok(indexes)
    }

    async fn checks(&self, database: &str, table: &str) -> Result<Vec<CheckConstraint>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT c.CONSTRAINT_NAME, c.CHECK_CLAUSE \
                 FROM information_schema.CHECK_CONSTRAINTS c \
                 JOIN information_schema.TABLE_CONSTRAINTS t \
                 ON t.CONSTRAINT_SCHEMA = c.CONSTRAINT_SCHEMA \
                 AND t.CONSTRAINT_NAME = c.CONSTRAINT_NAME \
                 WHERE t.TABLE_SCHEMA = ? AND t.TABLE_NAME = ? AND t.CONSTRAINT_TYPE = 'CHECK' \
                 ORDER BY c.CONSTRAINT_NAME",
                (database, table),
            )
            .await
            // Servers before checks existed have no such table.
            .unwrap_or_default();
        Ok(rows
            .into_iter()
            .map(|row| {
                let mut v = row.unwrap().into_iter();
                CheckConstraint {
                    name: string(&mut v),
                    expression: string(&mut v),
                }
            })
            .collect())
    }

    fn supports_checks(&self) -> bool {
        true
    }

    async fn partitions(&self, database: &str, table: &str) -> Result<Vec<PartitionInfo>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT PARTITION_NAME, SUBPARTITION_NAME, PARTITION_METHOD, \
                 PARTITION_EXPRESSION, PARTITION_DESCRIPTION, TABLE_ROWS, \
                 DATA_LENGTH + INDEX_LENGTH FROM information_schema.PARTITIONS \
                 WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND PARTITION_NAME IS NOT NULL \
                 ORDER BY PARTITION_ORDINAL_POSITION, SUBPARTITION_ORDINAL_POSITION",
                (database, table),
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let mut v = row.unwrap().into_iter();
                let (name, sub) = (string(&mut v), string(&mut v));
                let (method, expression, bounds) = (string(&mut v), string(&mut v), string(&mut v));
                let (count, size) = (string(&mut v), string(&mut v));
                PartitionInfo {
                    name: if sub.is_empty() {
                        name
                    } else {
                        format!("{name} / {sub}")
                    },
                    method,
                    expression,
                    bounds,
                    rows: count.parse().ok(),
                    size_bytes: size.parse().ok(),
                }
            })
            .collect())
    }

    fn supports_accounts(&self) -> bool {
        true
    }

    async fn accounts(&self) -> Result<Vec<Account>> {
        let rows = self
            .text_rows("SELECT User, Host FROM mysql.user ORDER BY User, Host")
            .await?;
        let text = |value: Option<&Value>| match value {
            Some(Value::Text(text)) => text.to_string(),
            _ => String::new(),
        };
        Ok(rows
            .rows
            .iter()
            .map(|row| Account {
                name: text(row.first()),
                host: text(row.get(1)),
            })
            .collect())
    }

    fn privilege_names(&self, scope: &str) -> &'static [&'static str] {
        if scope.is_empty() {
            MYSQL_GLOBAL_PRIVILEGES
        } else {
            MYSQL_DATABASE_PRIVILEGES
        }
    }

    async fn privileges(&self, account: &Account, scope: &str) -> Result<Vec<String>> {
        let rows = self
            .text_rows(&format!("SHOW GRANTS FOR {}", self.account_name(account)))
            .await?;
        let grants: Vec<String> = rows
            .rows
            .iter()
            .filter_map(|row| match row.first() {
                Some(Value::Text(text)) => Some(text.to_string()),
                _ => None,
            })
            .collect();
        Ok(held_in_grants(&grants, scope, self.privilege_names(scope)))
    }

    fn account_change_sql(&self, change: &AccountChange) -> Result<Vec<String>> {
        let target = |scope: &str| {
            if scope.is_empty() {
                "*.*".to_owned()
            } else {
                // `_` and `%` in the name of a database are wildcards in a grant.
                format!(
                    "{}.*",
                    self.escape_identifier(&scope.replace('_', "\\_").replace('%', "\\%"))
                )
            }
        };
        Ok(match change {
            AccountChange::Create { account, password } => {
                if account.name.is_empty() {
                    return Err(Error::Invalid("an account needs a name".into()));
                }
                let name = self.account_name(account);
                if password.is_empty() {
                    vec![format!("CREATE USER {name}")]
                } else {
                    vec![format!(
                        "CREATE USER {name} IDENTIFIED BY {}",
                        self.escape_literal(password)
                    )]
                }
            }
            AccountChange::Drop(account) => {
                vec![format!("DROP USER {}", self.account_name(account))]
            }
            AccountChange::Password { account, password } => vec![format!(
                "ALTER USER {} IDENTIFIED BY {}",
                self.account_name(account),
                self.escape_literal(password)
            )],
            AccountChange::Grant {
                account,
                scope,
                privileges,
            } => {
                let privileges = checked(privileges, self.privilege_names(scope))?;
                let option = privileges.iter().any(|p| p == "GRANT OPTION");
                let plain: Vec<&str> = privileges
                    .iter()
                    .filter(|p| *p != "GRANT OPTION")
                    .map(String::as_str)
                    .collect();
                vec![format!(
                    "GRANT {} ON {} TO {}{}",
                    if plain.is_empty() {
                        "USAGE".to_owned()
                    } else {
                        plain.join(", ")
                    },
                    target(scope),
                    self.account_name(account),
                    if option { " WITH GRANT OPTION" } else { "" }
                )]
            }
            AccountChange::Revoke {
                account,
                scope,
                privileges,
            } => {
                let privileges = checked(privileges, self.privilege_names(scope))?;
                vec![format!(
                    "REVOKE {} ON {} FROM {}",
                    privileges.join(", "),
                    target(scope),
                    self.account_name(account)
                )]
            }
        })
    }

    fn index_methods(&self) -> &'static [&'static str] {
        &["BTREE", "HASH"]
    }

    fn supports_index_prefix(&self) -> bool {
        true
    }

    async fn foreign_keys(&self, database: &str, table: &str) -> Result<Vec<ForeignKey>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT k.CONSTRAINT_NAME, k.COLUMN_NAME, k.REFERENCED_TABLE_NAME, \
                 k.REFERENCED_COLUMN_NAME, r.UPDATE_RULE, r.DELETE_RULE \
                 FROM information_schema.KEY_COLUMN_USAGE k \
                 JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
                 ON k.CONSTRAINT_NAME = r.CONSTRAINT_NAME \
                 AND k.CONSTRAINT_SCHEMA = r.CONSTRAINT_SCHEMA AND k.TABLE_NAME = r.TABLE_NAME \
                 WHERE k.TABLE_SCHEMA = ? AND k.TABLE_NAME = ? \
                 AND k.REFERENCED_TABLE_NAME IS NOT NULL \
                 ORDER BY k.CONSTRAINT_NAME, k.ORDINAL_POSITION",
                (database, table),
            )
            .await?;
        let mut keys = BTreeMap::<String, ForeignKey>::new();
        for row in rows {
            let mut v = row.unwrap().into_iter();
            let (name, column) = (string(&mut v), string(&mut v));
            let (referenced_table, referenced) = (string(&mut v), string(&mut v));
            let (on_update, on_delete) = (string(&mut v), string(&mut v));
            let key = keys.entry(name.clone()).or_insert_with(|| ForeignKey {
                name,
                referenced_table,
                on_update,
                on_delete,
                ..Default::default()
            });
            key.columns.push(column);
            key.referenced_columns.push(referenced);
        }
        Ok(keys.into_values().collect())
    }

    async fn create_statement(&self, database: &str, table: &str) -> Result<String> {
        let sql = format!("SHOW CREATE TABLE {}", self.qualified(database, table));
        let rows = self.text_rows(&sql).await?;
        // The second column, for tables and views alike.
        match rows.rows.first().and_then(|r| r.get(1)) {
            Some(Value::Text(statement)) => Ok(statement.to_string()),
            _ => Ok(String::new()),
        }
    }

    fn schema_change_sql(
        &self,
        database: &str,
        table: &str,
        change: &SchemaChange,
    ) -> Result<Vec<String>> {
        let alter = format!("ALTER TABLE {}", self.qualified(database, table));
        let action = match change {
            SchemaChange::AddColumn { column, position } => format!(
                "ADD COLUMN {}{}",
                self.column_definition(column)?,
                self.position(position)
            ),
            SchemaChange::ModifyColumn {
                old,
                column,
                position,
            } => format!(
                "CHANGE COLUMN {} {}{}",
                self.escape_identifier(&old.name),
                self.column_definition(column)?,
                self.position(position)
            ),
            SchemaChange::DropColumn(name) => {
                format!("DROP COLUMN {}", self.escape_identifier(name))
            }
            SchemaChange::AddIndex(index) => {
                if index.columns.is_empty() {
                    return Err(Error::Invalid("an index needs columns".into()));
                }
                let columns = index_columns(self, index, true);
                let using = index_method(index)?;
                let kind = match index.kind {
                    IndexKind::Primary => {
                        return Ok(vec![format!("{alter} ADD PRIMARY KEY ({columns}){using}")]);
                    }
                    IndexKind::Unique => "UNIQUE INDEX",
                    IndexKind::Index => "INDEX",
                    IndexKind::Fulltext => "FULLTEXT INDEX",
                    IndexKind::Spatial => "SPATIAL INDEX",
                };
                if index.name.is_empty() {
                    format!("ADD {kind} ({columns}){using}")
                } else {
                    format!(
                        "ADD {kind} {} ({columns}){using}",
                        self.escape_identifier(&index.name)
                    )
                }
            }
            SchemaChange::SetOptions { old, new } => {
                return objects::table_options(self, database, table, old, new);
            }
            SchemaChange::DropIndex(index) if index.kind == IndexKind::Primary => {
                "DROP PRIMARY KEY".into()
            }
            SchemaChange::DropIndex(index) => {
                format!("DROP INDEX {}", self.escape_identifier(&index.name))
            }
            SchemaChange::AddForeignKey(key) => {
                if key.columns.is_empty()
                    || key.referenced_table.is_empty()
                    || key.columns.len() != key.referenced_columns.len()
                {
                    return Err(Error::Invalid(
                        "a foreign key needs matching columns and a referenced table".into(),
                    ));
                }
                let mut sql = String::from("ADD");
                if !key.name.is_empty() {
                    sql += &format!(" CONSTRAINT {}", self.escape_identifier(&key.name));
                }
                sql += &format!(
                    " FOREIGN KEY ({}) REFERENCES {} ({})",
                    self.identifiers(&key.columns),
                    self.qualified(database, &key.referenced_table),
                    self.identifiers(&key.referenced_columns)
                );
                for (clause, rule) in [("ON UPDATE", &key.on_update), ("ON DELETE", &key.on_delete)]
                {
                    if rule.is_empty() {
                        continue;
                    }
                    let rule = rule.to_ascii_uppercase();
                    if !FOREIGN_KEY_RULES.contains(&rule.as_str()) {
                        return Err(Error::Invalid(format!("invalid {clause} rule: {rule}")));
                    }
                    sql += &format!(" {clause} {rule}");
                }
                sql
            }
            SchemaChange::DropForeignKey(name) => {
                format!("DROP FOREIGN KEY {}", self.escape_identifier(name))
            }
            SchemaChange::AddCheck(check) => add_check_clause(self, check)?,
            SchemaChange::DropCheck(name) => {
                format!("DROP CONSTRAINT {}", self.escape_identifier(name))
            }
        };
        Ok(vec![format!("{alter} {action}")])
    }

    async fn completions(&self, database: &str) -> Result<Vec<(String, Vec<String>)>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT TABLE_NAME, COLUMN_NAME FROM information_schema.COLUMNS \
                 WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME, ORDINAL_POSITION",
                (database,),
            )
            .await?;
        let mut tables: Vec<(String, Vec<String>)> = Vec::new();
        for row in rows {
            let mut v = row.unwrap().into_iter();
            let (table, column) = (string(&mut v), string(&mut v));
            match tables.last_mut().filter(|(name, _)| *name == table) {
                Some((_, columns)) => columns.push(column),
                None => tables.push((table, vec![column])),
            }
        }
        Ok(tables)
    }

    async fn insert_rows(
        &self,
        database: &str,
        table: &str,
        columns: &[String],
        rows: &[Vec<Value>],
    ) -> Result<u64> {
        if columns.is_empty() || rows.is_empty() {
            return Ok(0);
        }
        if rows.iter().any(|r| r.len() != columns.len()) {
            return Err(Error::Invalid("every row needs a value per column".into()));
        }
        let target = self.qualified(database, table);
        let started = Instant::now();
        let mut conn = self.conn(None).await?;
        conn.query_drop("START TRANSACTION").await?;
        let outcome = self.insert_batches(&mut conn, &target, columns, rows).await;
        let outcome = match outcome {
            Ok(()) => conn.query_drop("COMMIT").await.map_err(Error::from),
            Err(error) => {
                // The original error matters more than a failed rollback.
                let _ = conn.query_drop("ROLLBACK").await;
                Err(error)
            }
        };
        let summary = format!("INSERT INTO {target} ({} rows)", rows.len());
        log::record(
            &summary,
            started.elapsed(),
            outcome.as_ref().err().map(Error::to_string),
        );
        outcome.map(|()| rows.len() as u64)
    }

    async fn cancel(&self, handle: &CancelHandle) -> Result<()> {
        handle.mark_cancelled();
        if let Some(Cancellation::Server(id)) = handle.get() {
            let kill = format!("KILL QUERY {id}");
            self.conn(None).await?.query_drop(kill).await?;
        }
        Ok(())
    }

    async fn processes(&self) -> Result<Rows> {
        self.text_rows("SHOW FULL PROCESSLIST").await
    }

    async fn kill_process(&self, id: u64) -> Result<()> {
        self.text_rows(&format!("KILL {id}")).await.map(drop)
    }

    async fn command_statistics(&self) -> Result<Vec<(String, String)>> {
        let status = self.text_rows("SHOW GLOBAL STATUS LIKE 'Com\\_%'").await?;
        let counts = status
            .rows
            .iter()
            .filter_map(|row| match (row.first(), row.get(1)) {
                (Some(Value::Text(name)), Some(Value::Text(count))) => Some((
                    name.strip_prefix("Com_").unwrap_or(name).to_owned(),
                    count.parse().unwrap_or(0),
                )),
                _ => None,
            })
            .collect();
        Ok(shares(counts))
    }

    async fn table_details(&self, database: &str) -> Result<Rows> {
        let sql = format!(
            "SELECT TABLE_NAME AS Name, TABLE_TYPE AS Kind, TABLE_ROWS AS `Rows`, \
             DATA_LENGTH + INDEX_LENGTH AS Size, ENGINE AS Engine, CREATE_TIME AS Created, \
             UPDATE_TIME AS Updated, TABLE_COMMENT AS Comment \
             FROM information_schema.TABLES WHERE TABLE_SCHEMA = {} ORDER BY TABLE_NAME",
            self.escape_literal(database)
        );
        self.text_rows(&sql).await
    }

    async fn server_info(&self) -> Result<Vec<(String, String)>> {
        let sql = "SELECT VERSION() AS Version, @@version_comment AS Distribution, \
                   CURRENT_USER() AS `User`, @@hostname AS Host, @@port AS Port, \
                   @@version_compile_os AS System, @@character_set_server AS `Character set`";
        let mut info = first_row(&self.text_rows(sql).await?);
        let up = self.text_rows("SHOW GLOBAL STATUS LIKE 'Uptime'").await?;
        if let Some(Value::Text(seconds)) = up.rows.first().and_then(|r| r.get(1)) {
            info.push(("Uptime".into(), seconds.to_string()));
        }
        Ok(info)
    }

    async fn variables(&self) -> Result<(Rows, Rows)> {
        Ok((
            self.text_rows("SHOW VARIABLES").await?,
            self.text_rows("SHOW GLOBAL STATUS").await?,
        ))
    }

    fn maintenance_operations(&self) -> &'static [&'static str] {
        &["ANALYZE", "OPTIMIZE", "CHECK", "REPAIR"]
    }

    fn column_types(&self) -> &'static [TypeFamily] {
        const fn family(name: &'static str, types: &'static [&'static str]) -> TypeFamily {
            TypeFamily { name, types }
        }
        const TYPES: &[TypeFamily] = &[
            family(
                "Integer",
                &["TINYINT", "SMALLINT", "MEDIUMINT", "INT", "BIGINT", "BIT"],
            ),
            family("Real", &["DECIMAL", "FLOAT", "DOUBLE"]),
            family(
                "Text",
                &[
                    "CHAR",
                    "VARCHAR",
                    "TINYTEXT",
                    "TEXT",
                    "MEDIUMTEXT",
                    "LONGTEXT",
                ],
            ),
            family(
                "Binary",
                &[
                    "BINARY",
                    "VARBINARY",
                    "TINYBLOB",
                    "BLOB",
                    "MEDIUMBLOB",
                    "LONGBLOB",
                ],
            ),
            family("Time", &["DATE", "DATETIME", "TIMESTAMP", "TIME", "YEAR"]),
            family(
                "Geometry",
                &[
                    "GEOMETRY",
                    "POINT",
                    "LINESTRING",
                    "POLYGON",
                    "MULTIPOINT",
                    "MULTILINESTRING",
                    "MULTIPOLYGON",
                    "GEOMETRYCOLLECTION",
                ],
            ),
            family("Other", &["ENUM", "SET", "JSON"]),
        ];
        TYPES
    }

    fn supports_unsigned(&self) -> bool {
        true
    }

    async fn objects(&self, database: &str) -> Result<Vec<DbObject>> {
        let mut conn = self.conn(None).await?;
        let queries = [
            (
                ObjectKind::View,
                "SELECT TABLE_NAME, NULL FROM information_schema.VIEWS WHERE TABLE_SCHEMA = ?",
            ),
            (
                ObjectKind::Procedure,
                "SELECT ROUTINE_NAME, NULL FROM information_schema.ROUTINES \
                 WHERE ROUTINE_SCHEMA = ? AND ROUTINE_TYPE = 'PROCEDURE'",
            ),
            (
                ObjectKind::Function,
                "SELECT ROUTINE_NAME, NULL FROM information_schema.ROUTINES \
                 WHERE ROUTINE_SCHEMA = ? AND ROUTINE_TYPE = 'FUNCTION'",
            ),
            (
                ObjectKind::Trigger,
                "SELECT TRIGGER_NAME, EVENT_OBJECT_TABLE FROM information_schema.TRIGGERS \
                 WHERE TRIGGER_SCHEMA = ?",
            ),
            (
                ObjectKind::Event,
                "SELECT EVENT_NAME, NULL FROM information_schema.EVENTS WHERE EVENT_SCHEMA = ?",
            ),
        ];
        let mut found = Vec::new();
        for (kind, sql) in queries {
            let rows: Vec<Row> = conn.exec(sql, (database,)).await?;
            for row in rows {
                let mut values = row.unwrap().into_iter();
                found.push(DbObject {
                    kind,
                    name: string(&mut values),
                    detail: optional_string(&mut values),
                });
            }
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    }

    async fn object_definition(&self, database: &str, object: &DbObject) -> Result<String> {
        let sql = format!(
            "SHOW CREATE {} {}.{}",
            object.kind.keyword(),
            self.escape_identifier(database),
            self.escape_identifier(&object.name)
        );
        let rows = self.text_rows(&sql).await?;
        // Which column holds the statement depends on what was asked for.
        let column = match object.kind {
            ObjectKind::View => 1,
            ObjectKind::Event => 3,
            _ => 2,
        };
        Ok(match rows.rows.first().and_then(|row| row.get(column)) {
            Some(Value::Text(text)) => text.to_string(),
            _ => String::new(),
        })
    }

    async fn table_options(&self, database: &str, table: &str) -> Result<Option<TableOptions>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT ENGINE, ROW_FORMAT, TABLE_COLLATION, TABLE_COMMENT, AUTO_INCREMENT \
                 FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND TABLE_TYPE = 'BASE TABLE'",
                (database, table),
            )
            .await?;
        Ok(rows.into_iter().next().map(|row| {
            let text = |i: usize| row.get::<Option<String>, _>(i).flatten();
            TableOptions {
                engine: text(0),
                row_format: text(1).map(|f| f.to_ascii_uppercase()),
                collation: text(2),
                comment: Some(text(3).unwrap_or_default()),
                auto_increment: row.get::<Option<u64>, _>(4).flatten(),
            }
        }))
    }

    async fn engines(&self) -> Result<Vec<String>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .query(
                "SELECT ENGINE FROM information_schema.ENGINES \
                 WHERE SUPPORT IN ('YES', 'DEFAULT') ORDER BY ENGINE",
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| string(&mut r.unwrap().into_iter()))
            .collect())
    }

    async fn database_collation(&self, database: &str) -> Result<Option<String>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .exec(
                "SELECT DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA \
                 WHERE SCHEMA_NAME = ?",
                (database,),
            )
            .await?;
        Ok(rows
            .into_iter()
            .next()
            .map(|r| string(&mut r.unwrap().into_iter())))
    }

    async fn collations(&self) -> Result<Vec<Collation>> {
        let rows: Vec<Row> = self
            .conn(None)
            .await?
            .query(
                "SELECT CHARACTER_SET_NAME, COLLATION_NAME, IS_DEFAULT \
                 FROM information_schema.COLLATIONS ORDER BY CHARACTER_SET_NAME, COLLATION_NAME",
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let mut v = r.unwrap().into_iter();
                Collation {
                    charset: string(&mut v),
                    name: string(&mut v),
                    is_default: string(&mut v).eq_ignore_ascii_case("yes"),
                }
            })
            .collect())
    }

    async fn maintain(&self, database: &str, table: &str, operation: &str) -> Result<Vec<String>> {
        if !self.maintenance_operations().contains(&operation) {
            return Err(Error::Invalid(format!("unknown operation: {operation}")));
        }
        let sql = format!("{operation} TABLE {}", self.qualified(database, table));
        let answer = self.text_rows(&sql).await?;
        // The first two columns repeat the table and the operation.
        Ok(answer
            .rows
            .iter()
            .map(|row| {
                let cells: Vec<&str> = row
                    .iter()
                    .skip(2)
                    .map(|v| match v {
                        Value::Text(text) => &**text,
                        _ => "",
                    })
                    .collect();
                cells.join(": ")
            })
            .collect())
    }
}
