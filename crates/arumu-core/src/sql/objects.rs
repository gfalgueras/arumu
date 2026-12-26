//! Statements that create, change and drop the objects of a server: databases, and later
//! tables, views and the rest. Each takes the dialect, so that quoting and the differences
//! between engines are in one place.

use super::Syntax;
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

#[cfg(test)]
mod tests {
    use super::*;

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
