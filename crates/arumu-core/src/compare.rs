//! Comparing the structure of two tables.

use crate::{CheckConstraint, ColumnInfo, Connection, ForeignKey, IndexInfo, Result};

/// What describes a table, apart from its rows.
#[derive(Debug, Clone, Default)]
pub struct Structure {
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<ForeignKey>,
    pub checks: Vec<CheckConstraint>,
}

/// One thing that is not the same in both tables; `None` is what a table does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    /// `column`, `index`, `foreign key` or `check`.
    pub kind: &'static str,
    pub name: String,
    pub first: Option<String>,
    pub second: Option<String>,
}

pub async fn read(driver: &Connection, database: &str, table: &str) -> Result<Structure> {
    Ok(Structure {
        columns: driver.columns(database, table).await?,
        indexes: driver.indexes(database, table).await?,
        foreign_keys: driver.foreign_keys(database, table).await?,
        checks: driver.checks(database, table).await?,
    })
}

fn column(c: &ColumnInfo) -> String {
    let mut text = c.column_type.clone();
    text += if c.nullable { " NULL" } else { " NOT NULL" };
    if let Some(default) = &c.default {
        text += &format!(" DEFAULT {default}");
    }
    if c.primary_key {
        text += " PRIMARY KEY";
    }
    for part in [&c.extra, &c.comment] {
        if !part.is_empty() {
            text += &format!(" {part}");
        }
    }
    if let Some(collation) = &c.collation {
        text += &format!(" COLLATE {collation}");
    }
    if let Some((expression, stored)) = &c.generated {
        text += &format!(
            " GENERATED AS ({expression}){}",
            if *stored { " STORED" } else { "" }
        );
    }
    text
}

fn index(i: &IndexInfo) -> String {
    format!("{:?} ({})", i.kind, i.columns.join(", "))
}

fn foreign_key(k: &ForeignKey) -> String {
    let mut text = format!(
        "({}) → {} ({})",
        k.columns.join(", "),
        k.referenced_table,
        k.referenced_columns.join(", ")
    );
    for rule in [&k.on_update, &k.on_delete] {
        if !rule.is_empty() {
            text += &format!(" {rule}");
        }
    }
    text
}

/// The things of one kind that differ, by name.
fn by_name<T>(
    kind: &'static str,
    first: &[T],
    second: &[T],
    name: impl Fn(&T) -> &str,
    describe: impl Fn(&T) -> String,
    out: &mut Vec<Difference>,
) {
    for a in first {
        let other = second.iter().find(|b| name(b) == name(a));
        let (first, second) = (Some(describe(a)), other.map(&describe));
        if first != second {
            out.push(Difference {
                kind,
                name: name(a).to_owned(),
                first,
                second,
            });
        }
    }
    for b in second {
        if !first.iter().any(|a| name(a) == name(b)) {
            out.push(Difference {
                kind,
                name: name(b).to_owned(),
                first: None,
                second: Some(describe(b)),
            });
        }
    }
}

/// What is not the same in `first` and `second`: columns, indexes, foreign keys and checks, each
/// matched by name.
pub fn compare(first: &Structure, second: &Structure) -> Vec<Difference> {
    let mut out = Vec::new();
    by_name(
        "column",
        &first.columns,
        &second.columns,
        |c| &c.name,
        column,
        &mut out,
    );
    by_name(
        "index",
        &first.indexes,
        &second.indexes,
        |i| &i.name,
        index,
        &mut out,
    );
    by_name(
        "foreign key",
        &first.foreign_keys,
        &second.foreign_keys,
        |k| &k.name,
        foreign_key,
        &mut out,
    );
    by_name(
        "check",
        &first.checks,
        &second.checks,
        |c| &c.name,
        |c| c.expression.clone(),
        &mut out,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IndexKind;

    fn col(name: &str, kind: &str, nullable: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            column_type: kind.into(),
            nullable,
            ..Default::default()
        }
    }

    #[test]
    fn lists_what_is_missing_and_what_changed() {
        let first = Structure {
            columns: vec![
                col("id", "int", false),
                col("name", "varchar(20)", true),
                col("old", "int", true),
            ],
            indexes: vec![IndexInfo {
                name: "by_name".into(),
                columns: vec!["name".into()],
                kind: IndexKind::Index,
                ..Default::default()
            }],
            ..Default::default()
        };
        let second = Structure {
            columns: vec![
                col("id", "int", false),
                col("name", "varchar(50)", true),
                col("new", "int", true),
            ],
            checks: vec![CheckConstraint {
                name: "positive".into(),
                expression: "id > 0".into(),
            }],
            ..Default::default()
        };
        let differences = compare(&first, &second);
        let summary: Vec<(&str, &str, bool, bool)> = differences
            .iter()
            .map(|d| {
                (
                    d.kind,
                    d.name.as_str(),
                    d.first.is_some(),
                    d.second.is_some(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("column", "name", true, true),
                ("column", "old", true, false),
                ("column", "new", false, true),
                ("index", "by_name", true, false),
                ("check", "positive", false, true),
            ]
        );
        assert!(compare(&first, &first).is_empty());
    }
}
