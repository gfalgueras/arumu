//! Statements that create, change and drop the objects of a server: databases, and later
//! tables, views and the rest. Each takes the dialect, so that quoting and the differences
//! between engines are in one place.

use super::Syntax;
use crate::admin::{ColumnInfo, TableOptions};
use crate::driver::Dialect;
use crate::error::{Error, Result};
use crate::types::{DbObject, ObjectKind};

/// A character set or collation name goes in the statement as it is, so it must be one word.
fn word(value: &str) -> Result<&str> {
    let value = value.trim();
    if !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(value)
    } else {
        Err(Error::Invalid(format!("not a valid name: {value}")))
    }
}

fn named(kind: &str, name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(Error::Invalid(format!("{kind} needs a name")));
    }
    Ok(())
}

fn no_databases<T>() -> Result<T> {
    Err(Error::Invalid(
        "SQLite has no databases to manage: a database is a file".into(),
    ))
}

/// The character set and collation as `CHARACTER SET … COLLATE …`, MySQL only.
fn character_set(charset: Option<&str>, collation: Option<&str>) -> Result<String> {
    let mut sql = String::new();
    if let Some(charset) = charset.filter(|c| !c.trim().is_empty()) {
        sql += &format!(" CHARACTER SET {}", word(charset)?);
    }
    if let Some(collation) = collation.filter(|c| !c.trim().is_empty()) {
        sql += &format!(" COLLATE {}", word(collation)?);
    }
    Ok(sql)
}

/// What a MySQL `FLUSH` empties or reloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flush {
    Privileges,
    Tables,
    Logs,
    Status,
    Hosts,
}

impl Flush {
    pub const ALL: [Flush; 5] = [
        Flush::Privileges,
        Flush::Tables,
        Flush::Logs,
        Flush::Status,
        Flush::Hosts,
    ];

    pub fn sql(self) -> &'static str {
        match self {
            Flush::Privileges => "FLUSH PRIVILEGES",
            Flush::Tables => "FLUSH TABLES",
            Flush::Logs => "FLUSH LOGS",
            Flush::Status => "FLUSH STATUS",
            Flush::Hosts => "FLUSH HOSTS",
        }
    }
}

pub fn create_database<D: Dialect + ?Sized>(
    dialect: &D,
    name: &str,
    charset: Option<&str>,
    collation: Option<&str>,
) -> Result<String> {
    named("a database", name)?;
    match dialect.syntax() {
        Syntax::MySql => Ok(format!(
            "CREATE DATABASE {}{}",
            dialect.escape_identifier(name.trim()),
            character_set(charset, collation)?
        )),
        // PostgreSQL takes an encoding, not a collation, and only from a clean template.
        Syntax::Postgres => Ok(match charset.filter(|c| !c.trim().is_empty()) {
            Some(encoding) => format!(
                "CREATE DATABASE {} TEMPLATE template0 ENCODING {}",
                dialect.escape_identifier(name.trim()),
                dialect.escape_literal(word(encoding)?)
            ),
            None => format!("CREATE DATABASE {}", dialect.escape_identifier(name.trim())),
        }),
        Syntax::Sqlite => no_databases(),
    }
}

/// Changes the character set and collation new tables of a database get. MySQL only.
pub fn alter_database<D: Dialect + ?Sized>(
    dialect: &D,
    name: &str,
    charset: Option<&str>,
    collation: Option<&str>,
) -> Result<String> {
    named("a database", name)?;
    let options = character_set(charset, collation)?;
    match dialect.syntax() {
        Syntax::MySql if options.is_empty() => {
            Err(Error::Invalid("pick a collation to change to".into()))
        }
        Syntax::MySql => Ok(format!(
            "ALTER DATABASE {}{options}",
            dialect.escape_identifier(name.trim())
        )),
        Syntax::Postgres => Err(Error::Invalid(
            "PostgreSQL cannot change the encoding of a database".into(),
        )),
        Syntax::Sqlite => no_databases(),
    }
}

/// A script that replaces a view, routine, trigger or event by what `definition` says: the
/// object is dropped and written again, unless the definition already replaces what is there.
pub fn edit_script<D: Dialect + ?Sized>(
    dialect: &D,
    database: &str,
    object: &DbObject,
    definition: &str,
) -> Result<String> {
    let definition = definition.trim().trim_end_matches(';').trim_end();
    let keyword = object.kind.keyword();
    let drop = drop_object(dialect, database, object)?.replacen(
        &format!("DROP {keyword} "),
        &format!("DROP {keyword} IF EXISTS "),
        1,
    );
    Ok(match dialect.syntax() {
        Syntax::MySql if object.kind == ObjectKind::View => format!("{drop};\n{definition};\n"),
        // The body of a routine holds semicolons of its own.
        Syntax::MySql => format!("DELIMITER //\n{drop}//\n{definition}//\nDELIMITER ;\n"),
        Syntax::Postgres
            if definition
                .to_ascii_uppercase()
                .starts_with("CREATE OR REPLACE") =>
        {
            format!("{definition};\n")
        }
        Syntax::Postgres | Syntax::Sqlite => format!("{drop};\n{definition};\n"),
    })
}

/// What an engine can hold besides tables, in the order a menu lists them.
pub fn object_kinds(syntax: Syntax) -> &'static [ObjectKind] {
    match syntax {
        Syntax::MySql => &[
            ObjectKind::View,
            ObjectKind::Procedure,
            ObjectKind::Function,
            ObjectKind::Trigger,
            ObjectKind::Event,
        ],
        Syntax::Postgres => &[
            ObjectKind::View,
            ObjectKind::Procedure,
            ObjectKind::Function,
            ObjectKind::Trigger,
        ],
        Syntax::Sqlite => &[ObjectKind::View, ObjectKind::Trigger],
    }
}

/// A script to start a new view, routine, trigger or event from, to be filled in.
pub fn new_object<D: Dialect + ?Sized>(
    dialect: &D,
    database: &str,
    kind: ObjectKind,
) -> Result<String> {
    if !object_kinds(dialect.syntax()).contains(&kind) {
        return Err(Error::Invalid(format!(
            "this engine has no {}s",
            kind.keyword().to_lowercase()
        )));
    }
    let q = |name: &str| dialect.escape_identifier(name);
    Ok(match (dialect.syntax(), kind) {
        (Syntax::MySql, ObjectKind::View) => format!(
            "CREATE VIEW {}.{} AS\nSELECT 1 AS id;\n",
            q(database),
            q("new_view")
        ),
        (Syntax::MySql, ObjectKind::Procedure) => format!(
            "DELIMITER //\nCREATE PROCEDURE {}.{}()\nBEGIN\n  SELECT 1;\nEND//\nDELIMITER ;\n",
            q(database),
            q("new_procedure")
        ),
        (Syntax::MySql, ObjectKind::Function) => format!(
            "DELIMITER //\nCREATE FUNCTION {}.{}() RETURNS INT DETERMINISTIC\nBEGIN\n  RETURN 1;\nEND//\nDELIMITER ;\n",
            q(database),
            q("new_function")
        ),
        (Syntax::MySql, ObjectKind::Trigger) => format!(
            "DELIMITER //\nCREATE TRIGGER {}.{} BEFORE INSERT ON {}.{} FOR EACH ROW\nBEGIN\n  SET NEW.id = NEW.id;\nEND//\nDELIMITER ;\n",
            q(database),
            q("new_trigger"),
            q(database),
            q("table_name")
        ),
        (Syntax::MySql, ObjectKind::Event) => format!(
            "CREATE EVENT {}.{}\nON SCHEDULE EVERY 1 DAY\nDO\n  SELECT 1;\n",
            q(database),
            q("new_event")
        ),
        (Syntax::Postgres, ObjectKind::View) => {
            "CREATE VIEW new_view AS\nSELECT 1 AS id;\n".to_owned()
        }
        (Syntax::Postgres, ObjectKind::Procedure) => {
            "CREATE PROCEDURE new_procedure()\nLANGUAGE plpgsql\nAS $$\nBEGIN\n  NULL;\nEND;\n$$;\n"
                .to_owned()
        }
        (Syntax::Postgres, ObjectKind::Function) => {
            "CREATE FUNCTION new_function() RETURNS integer\nLANGUAGE plpgsql\nAS $$\nBEGIN\n  RETURN 1;\nEND;\n$$;\n"
                .to_owned()
        }
        (Syntax::Postgres, ObjectKind::Trigger) => {
            "CREATE FUNCTION new_trigger_function() RETURNS trigger\nLANGUAGE plpgsql\nAS $$\nBEGIN\n  RETURN NEW;\nEND;\n$$;\n\nCREATE TRIGGER new_trigger BEFORE INSERT ON table_name\nFOR EACH ROW EXECUTE FUNCTION new_trigger_function();\n"
                .to_owned()
        }
        (Syntax::Sqlite, ObjectKind::View) => {
            "CREATE VIEW new_view AS\nSELECT 1 AS id;\n".to_owned()
        }
        (Syntax::Sqlite, ObjectKind::Trigger) => {
            "CREATE TRIGGER new_trigger AFTER INSERT ON table_name\nBEGIN\n  SELECT 1;\nEND;\n"
                .to_owned()
        }
        _ => return Err(Error::Invalid("not available here".into())),
    })
}

/// Drops a view, routine, trigger or event.
pub fn drop_object<D: Dialect + ?Sized>(
    dialect: &D,
    database: &str,
    object: &DbObject,
) -> Result<String> {
    named("an object", &object.name)?;
    let keyword = object.kind.keyword();
    let name = &object.name;
    match dialect.syntax() {
        Syntax::MySql => Ok(format!(
            "DROP {keyword} {}.{}",
            dialect.escape_identifier(database),
            dialect.escape_identifier(name)
        )),
        Syntax::Postgres => {
            let schema = dialect.escape_identifier(crate::postgres::SCHEMA);
            let name_in_schema = format!("{schema}.{}", dialect.escape_identifier(name));
            Ok(match object.kind {
                ObjectKind::View => format!("DROP VIEW {name_in_schema}"),
                ObjectKind::Procedure | ObjectKind::Function => format!(
                    "DROP {keyword} {name_in_schema}({})",
                    object.detail.as_deref().unwrap_or_default()
                ),
                ObjectKind::Trigger => format!(
                    "DROP TRIGGER {} ON {schema}.{}",
                    dialect.escape_identifier(name),
                    dialect.escape_identifier(object.detail.as_deref().unwrap_or_default())
                ),
                ObjectKind::Event => {
                    return Err(Error::Invalid("PostgreSQL has no events".into()));
                }
            })
        }
        Syntax::Sqlite => match object.kind {
            ObjectKind::View | ObjectKind::Trigger => Ok(format!(
                "DROP {keyword} {}",
                dialect.escape_identifier(name)
            )),
            _ => Err(Error::Invalid(format!("SQLite has no {keyword}s"))),
        },
    }
}

pub fn drop_database<D: Dialect + ?Sized>(dialect: &D, name: &str) -> Result<String> {
    named("a database", name)?;
    match dialect.syntax() {
        Syntax::MySql => Ok(format!(
            "DROP DATABASE {}",
            dialect.escape_identifier(name.trim())
        )),
        // `FORCE` closes the connections other sessions have to it.
        Syntax::Postgres => Ok(format!(
            "DROP DATABASE {} WITH (FORCE)",
            dialect.escape_identifier(name.trim())
        )),
        Syntax::Sqlite => no_databases(),
    }
}

/// The table as the statements of the engine name it: `db`.`table` on MySQL, in the one schema
/// that PostgreSQL shows, and by itself on SQLite.
pub fn qualified<D: Dialect + ?Sized>(dialect: &D, database: &str, table: &str) -> String {
    match dialect.syntax() {
        Syntax::MySql => format!(
            "{}.{}",
            dialect.escape_identifier(database),
            dialect.escape_identifier(table)
        ),
        Syntax::Postgres => format!(
            "{}.{}",
            dialect.escape_identifier(crate::postgres::SCHEMA),
            dialect.escape_identifier(table)
        ),
        Syntax::Sqlite => dialect.escape_identifier(table),
    }
}

/// A table with one column, a key that counts up by itself, as a start for adding the rest.
pub fn create_table<D: Dialect + ?Sized>(
    dialect: &D,
    database: &str,
    table: &str,
) -> Result<String> {
    named("a table", table)?;
    let (table, id) = (
        qualified(dialect, database, table.trim()),
        dialect.escape_identifier("id"),
    );
    Ok(match dialect.syntax() {
        Syntax::MySql => format!(
            "CREATE TABLE {table} ({id} INT UNSIGNED NOT NULL AUTO_INCREMENT, PRIMARY KEY ({id}))"
        ),
        Syntax::Postgres => format!(
            "CREATE TABLE {table} ({id} integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY)"
        ),
        Syntax::Sqlite => {
            format!("CREATE TABLE {table} ({id} INTEGER PRIMARY KEY AUTOINCREMENT)")
        }
    })
}

pub fn drop_table<D: Dialect + ?Sized>(dialect: &D, database: &str, table: &str) -> Result<String> {
    named("a table", table)?;
    Ok(format!(
        "DROP TABLE {}",
        qualified(dialect, database, table)
    ))
}

/// Empties a table. SQLite has no `TRUNCATE`, and its `DELETE` is as quick there.
pub fn truncate_table<D: Dialect + ?Sized>(
    dialect: &D,
    database: &str,
    table: &str,
) -> Result<Vec<String>> {
    named("a table", table)?;
    let table = qualified(dialect, database, table);
    Ok(vec![match dialect.syntax() {
        Syntax::Sqlite => format!("DELETE FROM {table}"),
        _ => format!("TRUNCATE TABLE {table}"),
    }])
}

pub fn rename_table<D: Dialect + ?Sized>(
    dialect: &D,
    database: &str,
    table: &str,
    new_name: &str,
) -> Result<String> {
    named("a table", table)?;
    named("a table", new_name)?;
    let new_name = new_name.trim();
    let old = qualified(dialect, database, table);
    Ok(match dialect.syntax() {
        Syntax::MySql => format!(
            "RENAME TABLE {old} TO {}",
            qualified(dialect, database, new_name)
        ),
        _ => format!(
            "ALTER TABLE {old} RENAME TO {}",
            dialect.escape_identifier(new_name)
        ),
    })
}

/// Where the name of the table ends in `CREATE TABLE [IF NOT EXISTS] name`, as byte range.
fn table_name_range(create: &str) -> Option<std::ops::Range<usize>> {
    let upper = create.to_ascii_uppercase();
    let mut at = upper.find("CREATE")? + "CREATE".len();
    let skip_blanks = |at: usize| at + create[at..].len() - create[at..].trim_start().len();
    for word in ["TABLE", "IF", "NOT", "EXISTS"] {
        let start = skip_blanks(at);
        if upper[start..].starts_with(word) {
            at = start + word.len();
        } else if word == "TABLE" {
            return None;
        }
    }
    let start = skip_blanks(at);
    let rest = &create[start..];
    let end = match rest.chars().next()? {
        quote @ ('"' | '`') => {
            // A doubled quote inside is part of the name.
            let mut chars = rest.char_indices().skip(1).peekable();
            loop {
                let (at, c) = chars.next()?;
                if c == quote {
                    if chars.peek().is_some_and(|&(_, next)| next == quote) {
                        chars.next();
                    } else {
                        break at + 1;
                    }
                }
            }
        }
        '[' => rest.find(']')? + 1,
        _ => rest
            .find(|c: char| c.is_whitespace() || c == '(')
            .unwrap_or(rest.len()),
    };
    Some(start..start + end)
}

/// A copy of a table. PostgreSQL and MySQL copy the definition themselves; SQLite is given the
/// original `CREATE TABLE` and names the copy in it, which keeps its keys and column types.
pub fn copy_table<D: Dialect + ?Sized>(
    dialect: &D,
    database: &str,
    table: &str,
    new_name: &str,
    with_data: bool,
    create_sql: &str,
) -> Result<Vec<String>> {
    named("a table", table)?;
    named("a table", new_name)?;
    let (from, to) = (
        qualified(dialect, database, table),
        qualified(dialect, database, new_name.trim()),
    );
    let mut statements = vec![match dialect.syntax() {
        Syntax::MySql => format!("CREATE TABLE {to} LIKE {from}"),
        Syntax::Postgres => format!("CREATE TABLE {to} (LIKE {from} INCLUDING ALL)"),
        Syntax::Sqlite => {
            let create: &str = super::split_statements(create_sql, Syntax::Sqlite)
                .into_iter()
                .next()
                .unwrap_or_default();
            let range = table_name_range(create).ok_or_else(|| {
                Error::Invalid("the CREATE statement of the table could not be read".into())
            })?;
            format!("{}{to}{}", &create[..range.start], &create[range.end..])
        }
    }];
    if with_data {
        statements.push(format!("INSERT INTO {to} SELECT * FROM {from}"));
    }
    Ok(statements)
}

/// The statements that take a table's options from `old` to `new`, for those that differ.
pub fn table_options<D: Dialect + ?Sized>(
    dialect: &D,
    database: &str,
    table: &str,
    old: &TableOptions,
    new: &TableOptions,
) -> Result<Vec<String>> {
    named("a table", table)?;
    let name = qualified(dialect, database, table);
    match dialect.syntax() {
        Syntax::MySql => {
            let mut clauses = Vec::new();
            if new.engine != old.engine
                && let Some(engine) = &new.engine
            {
                clauses.push(format!("ENGINE={}", word(engine)?));
            }
            if new.row_format != old.row_format
                && let Some(format) = &new.row_format
            {
                let format = format.trim().to_ascii_uppercase();
                if !crate::admin::ROW_FORMATS.contains(&format.as_str()) {
                    return Err(Error::Invalid(format!("not a row format: {format}")));
                }
                clauses.push(format!("ROW_FORMAT={format}"));
            }
            if new.collation != old.collation
                && let Some(collation) = &new.collation
            {
                clauses.push(format!("COLLATE={}", word(collation)?));
            }
            if new.comment != old.comment
                && let Some(comment) = &new.comment
            {
                clauses.push(format!("COMMENT={}", dialect.escape_literal(comment)));
            }
            if new.auto_increment != old.auto_increment
                && let Some(next) = new.auto_increment
            {
                clauses.push(format!("AUTO_INCREMENT={next}"));
            }
            Ok(if clauses.is_empty() {
                Vec::new()
            } else {
                vec![format!("ALTER TABLE {name} {}", clauses.join(", "))]
            })
        }
        Syntax::Postgres => Ok(match &new.comment {
            Some(comment) if new.comment != old.comment => {
                let value = if comment.is_empty() {
                    "NULL".to_owned()
                } else {
                    dialect.escape_literal(comment)
                };
                vec![format!("COMMENT ON TABLE {name} IS {value}")]
            }
            _ => Vec::new(),
        }),
        Syntax::Sqlite => Err(Error::Invalid(
            "SQLite tables have no options to change".into(),
        )),
    }
}

/// A statement to start from, which the person completes in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    Select,
    Insert,
    Update,
    Delete,
}

impl Template {
    pub const ALL: [Template; 4] = [
        Template::Select,
        Template::Insert,
        Template::Update,
        Template::Delete,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Template::Select => "SELECT",
            Template::Insert => "INSERT",
            Template::Update => "UPDATE",
            Template::Delete => "DELETE",
        }
    }
}

/// A statement over a table that is safe until it is edited: an `UPDATE` or `DELETE` is aimed at
/// `NULL`, which no row equals, so it changes nothing as it stands.
pub fn template<D: Dialect + ?Sized>(
    dialect: &D,
    template: Template,
    database: &str,
    table: &str,
    columns: &[ColumnInfo],
) -> String {
    let name = qualified(dialect, database, table);
    let ident = |c: &ColumnInfo| dialect.escape_identifier(&c.name);
    let writable: Vec<&ColumnInfo> = columns.iter().filter(|c| c.generated.is_none()).collect();
    let keys: Vec<&ColumnInfo> = columns.iter().filter(|c| c.primary_key).collect();
    let target = || {
        // The key if there is one, or else the first column, for the person to change.
        let by: Vec<&ColumnInfo> = if keys.is_empty() {
            columns.iter().take(1).collect()
        } else {
            keys.clone()
        };
        let conditions: Vec<String> = by.iter().map(|c| format!("{} = NULL", ident(c))).collect();
        if conditions.is_empty() {
            "WHERE 1 = 0".to_owned()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        }
    };
    match template {
        Template::Select => {
            let names: Vec<String> = columns.iter().map(ident).collect();
            let list = if names.is_empty() {
                "*".to_owned()
            } else {
                names.join(", ")
            };
            format!("SELECT {list}\nFROM {name}\nLIMIT 1000;")
        }
        Template::Insert => {
            let names: Vec<String> = writable.iter().map(|c| ident(c)).collect();
            // SQLite has no DEFAULT in a list of values.
            let defaults = dialect.syntax() != Syntax::Sqlite;
            let values: Vec<&str> = writable
                .iter()
                .map(|c| {
                    let counts = c.extra.to_lowercase().contains("auto_increment")
                        || c.extra.to_lowercase().contains("identity");
                    if defaults && (c.default.is_some() || counts) {
                        "DEFAULT"
                    } else {
                        "NULL"
                    }
                })
                .collect();
            format!(
                "INSERT INTO {name} ({})\nVALUES ({});",
                names.join(", "),
                values.join(", ")
            )
        }
        Template::Update => {
            let mut set: Vec<&ColumnInfo> = writable
                .iter()
                .copied()
                .filter(|c| !c.primary_key)
                .collect();
            if set.is_empty() {
                set = writable.clone();
            }
            let assignments: Vec<String> =
                set.iter().map(|c| format!("{} = NULL", ident(c))).collect();
            format!(
                "UPDATE {name}\nSET {}\n{};",
                assignments.join(", "),
                target()
            )
        }
        Template::Delete => format!("DELETE FROM {name}\n{};", target()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quoting(Syntax);
    impl Dialect for Quoting {
        fn escape_identifier(&self, name: &str) -> String {
            format!("`{name}`")
        }
        fn escape_literal(&self, value: &str) -> String {
            format!("'{value}'")
        }
        fn placeholder(&self, _: usize) -> String {
            "?".into()
        }
        fn syntax(&self) -> Syntax {
            self.0
        }
    }

    fn column(name: &str, key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            column_type: "int".into(),
            primary_key: key,
            ..Default::default()
        }
    }

    #[test]
    fn changes_only_the_options_that_differ() {
        let old = TableOptions {
            engine: Some("InnoDB".into()),
            row_format: Some("DYNAMIC".into()),
            collation: Some("utf8mb4_general_ci".into()),
            comment: Some(String::new()),
            auto_increment: Some(5),
        };
        let mysql = Quoting(Syntax::MySql);
        let change = |new: &TableOptions| table_options(&mysql, "db", "t", &old, new);
        assert_eq!(change(&old).unwrap(), Vec::<String>::new());
        let new = TableOptions {
            engine: Some("MyISAM".into()),
            comment: Some("it's".into()),
            auto_increment: Some(100),
            ..old.clone()
        };
        assert_eq!(
            change(&new).unwrap(),
            ["ALTER TABLE `db`.`t` ENGINE=MyISAM, COMMENT='it's', AUTO_INCREMENT=100"]
        );
        // A name that is more than one word, or a row format that is not one, is refused.
        let bad = TableOptions {
            engine: Some("x; DROP".into()),
            ..old.clone()
        };
        assert!(change(&bad).is_err());
        let bad = TableOptions {
            row_format: Some("huge".into()),
            ..old.clone()
        };
        assert!(change(&bad).is_err());
        // PostgreSQL has the comment alone, and SQLite nothing.
        let pg = Quoting(Syntax::Postgres);
        let old = TableOptions {
            comment: Some("a".into()),
            ..Default::default()
        };
        let new = TableOptions {
            comment: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(
            table_options(&pg, "db", "t", &old, &new).unwrap(),
            ["COMMENT ON TABLE `public`.`t` IS NULL"]
        );
        assert!(table_options(&Quoting(Syntax::Sqlite), "db", "t", &old, &new).is_err());
    }

    #[test]
    fn writes_statements_to_start_from() {
        let mut generated = column("total", false);
        generated.generated = Some(("a + b".into(), false));
        let mut counter = column("id", true);
        counter.extra = "auto_increment".into();
        let columns = vec![counter, column("name", false), generated];
        let mysql = Quoting(Syntax::MySql);
        let sql = |t| template(&mysql, t, "db", "people", &columns);
        assert_eq!(
            sql(Template::Select),
            "SELECT `id`, `name`, `total`\nFROM `db`.`people`\nLIMIT 1000;"
        );
        // The counting key takes its default, and a generated column is left out.
        assert_eq!(
            sql(Template::Insert),
            "INSERT INTO `db`.`people` (`id`, `name`)\nVALUES (DEFAULT, NULL);"
        );
        // Aimed at NULL, which no row equals, until it is edited.
        assert_eq!(
            sql(Template::Update),
            "UPDATE `db`.`people`\nSET `name` = NULL\nWHERE `id` = NULL;"
        );
        assert_eq!(
            sql(Template::Delete),
            "DELETE FROM `db`.`people`\nWHERE `id` = NULL;"
        );
        // SQLite cannot say DEFAULT, and a table without a key is aimed at its first column.
        let lite = Quoting(Syntax::Sqlite);
        let plain = vec![column("a", false), column("b", false)];
        assert_eq!(
            template(&lite, Template::Insert, "main", "t", &columns),
            "INSERT INTO `people` (`id`, `name`)\nVALUES (NULL, NULL);".replace("people", "t")
        );
        assert_eq!(
            template(&lite, Template::Delete, "main", "t", &plain),
            "DELETE FROM `t`\nWHERE `a` = NULL;"
        );
        assert_eq!(
            template(&lite, Template::Delete, "main", "t", &[]),
            "DELETE FROM `t`\nWHERE 1 = 0;"
        );
    }

    #[test]
    fn finds_the_name_in_a_create_statement() {
        let find = |sql: &str| table_name_range(sql).map(|r| sql[r].to_owned());
        assert_eq!(find("CREATE TABLE t (id int)"), Some("t".into()));
        assert_eq!(
            find("create table \"my t\"(id int)"),
            Some("\"my t\"".into())
        );
        assert_eq!(
            find("CREATE TABLE IF NOT EXISTS `a``b` (x)"),
            Some("`a``b`".into())
        );
        assert_eq!(find("CREATE TABLE [x y] (a)"), Some("[x y]".into()));
        assert_eq!(find("CREATE VIEW v AS SELECT 1"), None);
    }
}
