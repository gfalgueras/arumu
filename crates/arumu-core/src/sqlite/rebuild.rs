//! Changing a SQLite table in ways `ALTER TABLE` cannot: a new table is made, the rows are
//! copied into it, and it takes the place of the old one.

use crate::admin::{TableState, index_columns};
use crate::{ColumnInfo, Dialect, Error, IndexKind, Result, SchemaChange};

/// Run before the transaction begins, since SQLite ignores it inside one, and again after it.
pub(super) const FOREIGN_KEYS_OFF: &str = "PRAGMA foreign_keys = OFF";
pub(super) const FOREIGN_KEYS_ON: &str = "PRAGMA foreign_keys = ON";

/// Words in the statements of a table that the new one would not keep.
const NOT_KEPT: &[&str] = &[
    "CHECK",
    "AUTOINCREMENT",
    "COLLATE",
    "GENERATED",
    "STRICT",
    "WITHOUT",
    "CONFLICT",
];

fn has_word(sql: &str, words: &[&str]) -> bool {
    sql.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|word| words.iter().any(|w| word.eq_ignore_ascii_case(w)))
}

/// Whether a column belongs to the primary key, an index or a foreign key, which `DROP COLUMN`
/// refuses to remove.
pub(super) fn is_key(state: &TableState, name: &str) -> bool {
    state
        .columns
        .iter()
        .any(|c| c.name == name && c.primary_key)
        || state
            .indexes
            .iter()
            .any(|i| i.columns.iter().any(|c| c == name))
        || state
            .foreign_keys
            .iter()
            .any(|k| k.columns.iter().any(|c| c == name))
}

/// Whether `change` puts a column somewhere else, which a rename does not.
pub(super) fn moves(state: &TableState, change: &SchemaChange) -> bool {
    let SchemaChange::ModifyColumn { old, column, .. } = change else {
        return false;
    };
    let mut after = state.columns.clone();
    change.preview(&mut after, &mut Vec::new(), &mut Vec::new());
    let before = state.columns.iter().map(|c| {
        if c.name == old.name {
            &column.name
        } else {
            &c.name
        }
    });
    !before.eq(after.iter().map(|c| &c.name))
}

/// Whether the table is rebuilt to make `change`, when `ALTER TABLE` cannot.
pub(super) fn handles(change: &SchemaChange) -> bool {
    match change {
        SchemaChange::ModifyColumn { .. }
        | SchemaChange::DropColumn(_)
        | SchemaChange::AddForeignKey(_)
        | SchemaChange::DropForeignKey(_) => true,
        SchemaChange::AddIndex(index) | SchemaChange::DropIndex(index) => {
            index.kind == IndexKind::Primary
        }
        _ => false,
    }
}

fn definition(dialect: &impl Dialect, column: &ColumnInfo) -> Result<String> {
    if column.name.trim().is_empty() {
        return Err(Error::Invalid("a column needs a name".into()));
    }
    if column.generated.is_some() {
        return Err(Error::Invalid(
            "a table with generated columns cannot be rebuilt".into(),
        ));
    }
    let mut sql = dialect.escape_identifier(&column.name);
    if !column.column_type.trim().is_empty() {
        sql += &format!(" {}", column.column_type.trim());
    }
    if !column.nullable {
        sql += " NOT NULL";
    }
    if let Some(default) = column.default.as_deref().filter(|d| !d.trim().is_empty()) {
        // A default that is an expression needs the brackets; a literal accepts them.
        sql += &format!(" DEFAULT ({default})");
    }
    Ok(sql)
}

/// The statements that make `change` by building the table again.
pub(super) fn sql(
    dialect: &impl Dialect,
    table: &str,
    change: &SchemaChange,
    state: &TableState,
) -> Result<Vec<String>> {
    let parts = &state.definition;
    if has_word(&parts.table, NOT_KEPT) || parts.indexes.iter().any(|i| has_word(i, &["WHERE"])) {
        return Err(Error::Invalid(
            "this table has constraints, collations or indexes that rebuilding would lose".into(),
        ));
    }
    let (mut columns, mut indexes, mut keys) = (
        state.columns.clone(),
        state.indexes.clone(),
        state.foreign_keys.clone(),
    );
    change.preview(&mut columns, &mut indexes, &mut keys);
    if columns.is_empty() {
        return Err(Error::Invalid("a table needs a column".into()));
    }
    if indexes
        .iter()
        .any(|i| i.columns.iter().any(|c| c.is_empty()))
    {
        return Err(Error::Invalid(
            "this table has indexes on expressions, which rebuilding would lose".into(),
        ));
    }
    let ident = |name: &str| dialect.escape_identifier(name);
    let listed = |names: &[String]| {
        names
            .iter()
            .map(|n| ident(n))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let staging = format!("arumu_new_{table}");

    let mut body = columns
        .iter()
        .map(|c| definition(dialect, c))
        .collect::<Result<Vec<_>>>()?;
    // The latest is the one an edit added after dropping the old.
    if let Some(key) = indexes.iter().rev().find(|i| i.kind == IndexKind::Primary) {
        body.push(format!(
            "PRIMARY KEY ({})",
            index_columns(dialect, key, false)
        ));
    }
    let mut created = Vec::new();
    for index in indexes.iter().filter(|i| i.kind != IndexKind::Primary) {
        let unique = match index.kind {
            IndexKind::Unique => true,
            IndexKind::Index => false,
            _ => return Err(Error::Invalid("not available in SQLite".into())),
        };
        let columns = index_columns(dialect, index, false);
        if index.name.starts_with("sqlite_autoindex") {
            body.push(format!("UNIQUE ({columns})"));
            continue;
        }
        let name = if index.name.is_empty() {
            format!("{table}_{}", index.columns.join("_"))
        } else {
            index.name.clone()
        };
        created.push(format!(
            "CREATE {}INDEX {} ON {} ({columns})",
            if unique { "UNIQUE " } else { "" },
            ident(&name),
            ident(table)
        ));
    }
    for key in &keys {
        if key.columns.is_empty() || key.referenced_table.is_empty() {
            return Err(Error::Invalid(
                "a foreign key needs columns and a table".into(),
            ));
        }
        let mut sql = format!(
            "FOREIGN KEY ({}) REFERENCES {}",
            listed(&key.columns),
            ident(&key.referenced_table)
        );
        if key.referenced_columns.iter().any(|c| !c.is_empty()) {
            sql += &format!(" ({})", listed(&key.referenced_columns));
        }
        for (what, rule) in [("UPDATE", &key.on_update), ("DELETE", &key.on_delete)] {
            // SQLite reports its default as `NO ACTION`.
            if !rule.is_empty() && !rule.eq_ignore_ascii_case("NO ACTION") {
                if !rule.chars().all(|c| c.is_ascii_alphabetic() || c == ' ') {
                    return Err(Error::Invalid(format!("not a foreign key rule: {rule}")));
                }
                sql += &format!(" ON {what} {}", rule.to_ascii_uppercase());
            }
        }
        body.push(sql);
    }

    // What the new table takes from the old one, column by column.
    let renamed = match change {
        SchemaChange::ModifyColumn { old, column, .. } => Some((&column.name, &old.name)),
        _ => None,
    };
    let (mut into, mut from) = (Vec::new(), Vec::new());
    for column in &columns {
        let source = match renamed {
            Some((new, old)) if *new == column.name => old,
            _ => &column.name,
        };
        if state.columns.iter().any(|c| c.name == *source) {
            into.push(column.name.clone());
            from.push(source.clone());
        }
    }

    let mut script = vec![
        FOREIGN_KEYS_OFF.to_owned(),
        // Views and triggers that name the table must not stop it being dropped and renamed.
        "PRAGMA legacy_alter_table = ON".into(),
        format!(
            "CREATE TABLE {} (\n  {}\n)",
            ident(&staging),
            body.join(",\n  ")
        ),
    ];
    if !into.is_empty() {
        script.push(format!(
            "INSERT INTO {} ({}) SELECT {} FROM {}",
            ident(&staging),
            listed(&into),
            listed(&from),
            ident(table)
        ));
    }
    script.push(format!("DROP TABLE {}", ident(table)));
    script.push(format!(
        "ALTER TABLE {} RENAME TO {}",
        ident(&staging),
        ident(table)
    ));
    script.extend(created);
    script.extend(parts.triggers.iter().cloned());
    script.push("PRAGMA legacy_alter_table = OFF".into());
    script.push(FOREIGN_KEYS_ON.into());
    Ok(script)
}

/// Runs `statements` as one transaction, with foreign keys off around it if a rebuild needs that.
pub(super) fn atomic(statements: Vec<String>) -> Vec<String> {
    let off = statements.iter().any(|s| s == FOREIGN_KEYS_OFF);
    let mut script = Vec::new();
    if off {
        script.push(FOREIGN_KEYS_OFF.to_owned());
    }
    script.push("BEGIN".into());
    script.extend(
        statements
            .into_iter()
            .filter(|s| s != FOREIGN_KEYS_OFF && s != FOREIGN_KEYS_ON),
    );
    script.push("COMMIT".into());
    if off {
        script.push(FOREIGN_KEYS_ON.into());
    }
    script
}
