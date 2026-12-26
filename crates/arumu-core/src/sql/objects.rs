//! Statements that create, change and drop the objects of a server: databases, and later
//! tables, views and the rest. Each takes the dialect, so that quoting and the differences
//! between engines are in one place.

use super::Syntax;
use crate::driver::Dialect;
use crate::error::{Error, Result};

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
