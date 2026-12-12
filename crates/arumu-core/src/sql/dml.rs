//! Builds the statements behind grid edits, in the driver's dialect, binding
//! values instead of interpolating them.

use crate::{CellValue, Dialect, Error, Result, RowEdit, Value};

#[derive(Debug)]
pub struct BuiltStatement {
    pub sql: String,
    pub params: Vec<Value>,
    /// The same statement with values inlined, for the confirmation dialog.
    /// Never sent to the database.
    pub display: String,
}

struct Builder<'a, D: Dialect + ?Sized> {
    dialect: &'a D,
    out: BuiltStatement,
}

impl<D: Dialect + ?Sized> Builder<'_, D> {
    fn raw(&mut self, text: &str) {
        self.out.sql.push_str(text);
        self.out.display.push_str(text);
    }

    fn ident(&mut self, name: &str) {
        let escaped = self.dialect.escape_identifier(name);
        self.raw(&escaped);
    }

    fn bind(&mut self, value: &Value) {
        let shown = match value {
            Value::Null => return self.raw("NULL"),
            Value::Text(s) => self.dialect.escape_literal(s),
            Value::Binary(b) => {
                format!(
                    "X'{}'",
                    b.iter().map(|b| format!("{b:02X}")).collect::<String>()
                )
            }
        };
        self.out
            .sql
            .push_str(&self.dialect.placeholder(self.out.params.len()));
        self.out.display.push_str(&shown);
        self.out.params.push(value.clone());
    }

    fn cell(&mut self, value: &CellValue) {
        match value {
            CellValue::Value(v) => self.bind(v),
            CellValue::Expr(expr) => self.raw(expr),
        }
    }

    /// `= NULL` matches nothing, so NULL keys use `IS NULL`.
    fn where_key(&mut self, key: &[(String, Value)]) -> Result<()> {
        if key.is_empty() {
            return Err(Error::Invalid(
                "refusing to change rows without a key: the table has no primary key".into(),
            ));
        }
        for (i, (column, value)) in key.iter().enumerate() {
            self.raw(if i == 0 { " WHERE " } else { " AND " });
            self.ident(column);
            if *value == Value::Null {
                self.raw(" IS NULL");
            } else {
                self.raw(" = ");
                self.bind(value);
            }
        }
        Ok(())
    }
}

/// `table_ref` must already be escaped and qualified.
pub fn build_row_edit<D: Dialect + ?Sized>(
    dialect: &D,
    table_ref: &str,
    edit: &RowEdit,
) -> Result<BuiltStatement> {
    let out = BuiltStatement {
        sql: String::new(),
        params: Vec::new(),
        display: String::new(),
    };
    let mut b = Builder { dialect, out };
    match edit {
        RowEdit::Insert { values } => {
            if values.is_empty() {
                return Err(Error::Invalid("no columns to insert".into()));
            }
            b.raw(&format!("INSERT INTO {table_ref} ("));
            for (i, (column, _)) in values.iter().enumerate() {
                if i > 0 {
                    b.raw(", ");
                }
                b.ident(column);
            }
            b.raw(") VALUES (");
            for (i, (_, value)) in values.iter().enumerate() {
                if i > 0 {
                    b.raw(", ");
                }
                b.cell(value);
            }
            b.raw(")");
        }
        RowEdit::Update { key, column, value } => {
            b.raw(&format!("UPDATE {table_ref} SET "));
            b.ident(column);
            b.raw(" = ");
            b.cell(value);
            b.where_key(key)?;
        }
        RowEdit::Delete { key } => {
            b.raw(&format!("DELETE FROM {table_ref}"));
            b.where_key(key)?;
        }
    }
    Ok(b.out)
}
