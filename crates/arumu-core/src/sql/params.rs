//! `:name` parameters in a script: found outside strings and comments, and replaced by values
//! the person typed.

use std::collections::BTreeMap;
use std::ops::Range;

use super::Syntax;
use super::statements::{dollar_tag, end_of_line, is_name};
use crate::driver::Dialect;

/// The byte ranges of the `:name` parameters in `sql`, name included, colon too.
fn placeholders(sql: &str, syntax: Syntax) -> Vec<Range<usize>> {
    let bytes = sql.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                let escapes = match syntax {
                    Syntax::MySql => quote != b'`',
                    Syntax::Postgres => {
                        quote == b'\'' && i > 0 && matches!(bytes[i - 1], b'E' | b'e')
                    }
                    Syntax::Sqlite => false,
                };
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += if escapes && bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'[' if syntax == Syntax::Sqlite => {
                i = sql[i..].find(']').map_or(bytes.len(), |n| i + n);
            }
            b'$' if syntax == Syntax::Postgres && (i == 0 || !is_name(bytes[i - 1])) => {
                if let Some(tag) = dollar_tag(&sql[i..]) {
                    let body = i + tag.len();
                    i = sql[body..]
                        .find(tag)
                        .map_or(bytes.len(), |m| body + m + tag.len() - 1);
                }
            }
            b'#' if syntax == Syntax::MySql => i = end_of_line(bytes, i),
            b'-' if bytes.get(i + 1) == Some(&b'-')
                && (syntax != Syntax::MySql
                    || bytes.get(i + 2).is_none_or(u8::is_ascii_whitespace)) =>
            {
                i = end_of_line(bytes, i)
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = sql[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |n| i + 2 + n + 1);
            }
            // Not `::` (a cast), not the end of a name (`a:b`), and a name has to follow.
            b':' if (i == 0 || (bytes[i - 1] != b':' && !is_name(bytes[i - 1])))
                && bytes
                    .get(i + 1)
                    .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_') =>
            {
                let end = bytes[i + 1..]
                    .iter()
                    .position(|&b| !(b.is_ascii_alphanumeric() || b == b'_'))
                    .map_or(bytes.len(), |n| i + 1 + n);
                found.push(i..end);
                i = end - 1;
            }
            _ => {}
        }
        i += 1;
    }
    found
}

/// The names of the parameters in `sql`, each once, in the order they first appear.
pub fn parameters(sql: &str, syntax: Syntax) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for range in placeholders(sql, syntax) {
        let name = &sql[range.start + 1..range.end];
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// `sql` with each parameter replaced by the text given for it; one with no value stays as it is.
pub fn bind(sql: &str, syntax: Syntax, values: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut from = 0;
    for range in placeholders(sql, syntax) {
        out.push_str(&sql[from..range.start]);
        match values.get(&sql[range.start + 1..range.end]) {
            Some(value) => out.push_str(value),
            None => out.push_str(&sql[range.clone()]),
        }
        from = range.end;
    }
    out.push_str(&sql[from..]);
    out
}

/// What was typed for a parameter as SQL: a number, `NULL` or a quoted string as they are, any
/// other text as a string of the dialect.
pub fn literal<D: Dialect + ?Sized>(dialect: &D, typed: &str) -> String {
    let typed = typed.trim();
    let quoted = typed.len() >= 2 && typed.starts_with('\'') && typed.ends_with('\'');
    if typed.eq_ignore_ascii_case("null") || typed.parse::<f64>().is_ok() || quoted {
        typed.to_owned()
    } else {
        dialect.escape_literal(typed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn finds_parameters_outside_strings_and_comments() {
        let sql = "SELECT :id, ':not', \":no\", x::int, a:b, :name, :id -- :c\n /* :d */ FROM t \
                   WHERE n = :name AND @v := 1";
        assert_eq!(parameters(sql, Syntax::MySql), ["id", "name"]);
        assert_eq!(parameters(sql, Syntax::Postgres), ["id", "name"]);
        assert!(parameters("SELECT 1", Syntax::Sqlite).is_empty());
        // A dollar-quoted body is left alone in PostgreSQL.
        let body = "SELECT $f$ :hidden $f$, :shown";
        assert_eq!(parameters(body, Syntax::Postgres), ["shown"]);
        // A backslash hides a quote in MySQL strings only.
        let escaped = r"SELECT 'it\' :in', :out";
        assert_eq!(parameters(escaped, Syntax::MySql), ["out"]);
    }

    #[test]
    fn replaces_what_has_a_value() {
        let sql = "SELECT * FROM t WHERE a = :a AND b = ':a' AND c = :c";
        let bound = bind(sql, Syntax::MySql, &values(&[("a", "5")]));
        assert_eq!(bound, "SELECT * FROM t WHERE a = 5 AND b = ':a' AND c = :c");
        assert_eq!(bind(sql, Syntax::MySql, &BTreeMap::new()), sql);
        // Text with a placeholder in it is not looked into again.
        let bound = bind(
            ":a :b",
            Syntax::Sqlite,
            &values(&[("a", "':b'"), ("b", "1")]),
        );
        assert_eq!(bound, "':b' 1");
    }
}
