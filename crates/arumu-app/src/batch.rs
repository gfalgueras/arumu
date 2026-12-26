//! Edits kept to be posted together, shown on the rows as if they had been made.

use std::collections::BTreeSet;

use arumu_core::{CellValue, RowEdit, Rows, Value};

/// Which cells and rows of the page hold a pending edit.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Marks {
    /// (row, column of the data)
    pub changed: BTreeSet<(usize, usize)>,
    pub removed: BTreeSet<usize>,
    pub added: BTreeSet<usize>,
}

/// What a cell shows for an edit that is not run yet: the value, or the SQL as written.
fn shown(value: &CellValue) -> Value {
    match value {
        CellValue::Value(value) => value.clone(),
        CellValue::Expr(sql) => Value::text(sql.as_str()),
    }
}

/// The row of `rows` that has the key, if the page holds it.
fn find(rows: &Rows, key: &[(String, Value)]) -> Option<usize> {
    let at: Option<Vec<usize>> = key
        .iter()
        .map(|(name, _)| rows.columns.iter().position(|c| c == name))
        .collect();
    let at = at?;
    rows.rows.iter().position(|row| {
        key.iter()
            .zip(&at)
            .all(|((_, value), &column)| row.get(column) == Some(value))
    })
}

impl Marks {
    /// Makes `edit` to the rows on view, as far as the page holds what it is about.
    pub fn apply(&mut self, rows: &mut Rows, edit: &RowEdit) {
        match edit {
            RowEdit::Update { key, column, value } => {
                let target = rows.columns.iter().position(|c| c == column);
                if let (Some(row), Some(column)) = (find(rows, key), target) {
                    rows.rows[row][column] = shown(value);
                    self.changed.insert((row, column));
                }
            }
            RowEdit::Delete { key } => {
                if let Some(row) = find(rows, key) {
                    self.removed.insert(row);
                }
            }
            RowEdit::Insert { values } => {
                let mut row = vec![Value::Null; rows.columns.len()];
                for (name, value) in values {
                    if let Some(at) = rows.columns.iter().position(|c| c == name) {
                        row[at] = shown(value);
                    }
                }
                rows.rows.push(row);
                self.added.insert(rows.rows.len() - 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Rows {
        Rows {
            columns: vec!["id".into(), "name".into()],
            rows: vec![
                vec![Value::text("1"), Value::text("a")],
                vec![Value::text("2"), Value::text("b")],
            ],
            truncated: false,
        }
    }

    fn key(id: &str) -> Vec<(String, Value)> {
        vec![("id".into(), Value::text(id))]
    }

    #[test]
    fn edits_show_on_the_rows_they_are_about() {
        let mut rows = page();
        let mut marks = Marks::default();
        marks.apply(
            &mut rows,
            &RowEdit::Update {
                key: key("2"),
                column: "name".into(),
                value: CellValue::Value(Value::text("z")),
            },
        );
        marks.apply(&mut rows, &RowEdit::Delete { key: key("1") });
        marks.apply(
            &mut rows,
            &RowEdit::Insert {
                values: vec![("name".into(), CellValue::Expr("UPPER('q')".into()))],
            },
        );
        assert_eq!(rows.rows[1][1], Value::text("z"));
        assert_eq!(rows.rows.len(), 3);
        assert_eq!(rows.rows[2], vec![Value::Null, Value::text("UPPER('q')")]);
        assert_eq!(marks.changed, BTreeSet::from([(1, 1)]));
        assert_eq!(marks.removed, BTreeSet::from([0]));
        assert_eq!(marks.added, BTreeSet::from([2]));
        assert_ne!(marks, Marks::default());
    }

    #[test]
    fn a_row_changed_twice_is_found_by_its_new_key() {
        let mut rows = page();
        let mut marks = Marks::default();
        let rename = RowEdit::Update {
            key: key("1"),
            column: "id".into(),
            value: CellValue::Value(Value::text("9")),
        };
        let then = RowEdit::Update {
            key: key("9"),
            column: "name".into(),
            value: CellValue::Value(Value::text("n")),
        };
        marks.apply(&mut rows, &rename);
        marks.apply(&mut rows, &then);
        assert_eq!(rows.rows[0], vec![Value::text("9"), Value::text("n")]);
    }

    #[test]
    fn an_edit_of_a_row_that_is_not_on_the_page_changes_nothing() {
        let mut rows = page();
        let mut marks = Marks::default();
        marks.apply(
            &mut rows,
            &RowEdit::Update {
                key: key("7"),
                column: "name".into(),
                value: CellValue::Value(Value::text("z")),
            },
        );
        assert_eq!(marks, Marks::default());
        assert_eq!(rows.rows, page().rows);
    }
}
