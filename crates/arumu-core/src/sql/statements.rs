use std::ops::Range;

/// The dialects differ in what can hide a `;`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    MySql,
    Postgres,
    Sqlite,
}

/// Byte ranges of the `;`-separated statements in `sql`, untrimmed. Semicolons
/// inside strings, quoted identifiers and comments do not split.
fn segments(sql: &str, syntax: Syntax) -> Vec<Range<usize>> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    // What ends a statement; MySQL scripts change it with `DELIMITER`, to write routines.
    let mut delimiter = ";";
    while i < bytes.len() {
        if syntax == Syntax::MySql
            && let Some((token, line_end)) = delimiter_line(sql, i)
        {
            out.push(start..i);
            delimiter = token;
            start = (line_end + 1).min(bytes.len());
            i = start;
            continue;
        }
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                // Only MySQL, and PostgreSQL's E'…', escape with a backslash.
                let escapes = match syntax {
                    Syntax::MySql => quote != b'`',
                    Syntax::Postgres => {
                        quote == b'\'' && i > 0 && matches!(bytes[i - 1], b'E' | b'e')
                    }
                    Syntax::Sqlite => false,
                };
                i += 1;
                // A doubled quote closes and immediately reopens, which is fine.
                while i < bytes.len() && bytes[i] != quote {
                    i += if escapes && bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'[' if syntax == Syntax::Sqlite => {
                i = sql[i..].find(']').map_or(bytes.len(), |n| i + n);
            }
            // A dollar-quoted body, such as a function's.
            b'$' if syntax == Syntax::Postgres && (i == 0 || !is_name(bytes[i - 1])) => {
                if let Some(tag) = dollar_tag(&sql[i..]) {
                    let body = i + tag.len();
                    i = sql[body..]
                        .find(tag)
                        .map_or(bytes.len(), |m| body + m + tag.len() - 1);
                }
            }
            b'#' if syntax == Syntax::MySql => i = end_of_line(bytes, i),
            // MySQL needs a space after the dashes.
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
            // A trigger's body holds statements of its own, up to END.
            _ if delimiter != ";" && sql[i..].starts_with(delimiter) => {
                out.push(start..i);
                i += delimiter.len() - 1;
                start = i + 1;
            }
            b';' if delimiter == ";"
                && (syntax != Syntax::Sqlite || !inside_trigger(&sql[start..i])) =>
            {
                out.push(start..i);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(start..sql.len());
    out
}

/// A `DELIMITER x` line starting at `at`, which has to be the start of a line: the new
/// delimiter, and where the line ends.
fn delimiter_line(sql: &str, at: usize) -> Option<(&str, usize)> {
    let bytes = sql.as_bytes();
    if at > 0 && bytes[at - 1] != b'\n' {
        return None;
    }
    let rest = &sql[at..];
    let word = rest.get(..9)?;
    if !word.eq_ignore_ascii_case("delimiter") || !rest[9..].starts_with([' ', '\t']) {
        return None;
    }
    let line_end = rest.find('\n').map_or(sql.len(), |n| at + n);
    let token = sql[at + 9..line_end].trim();
    (!token.is_empty() && !token.contains(char::is_whitespace)).then_some((token, line_end))
}

pub(super) fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// The `$tag$` that `text` starts with. `$1` is a parameter, not a tag.
pub(super) fn dollar_tag(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let end = 1 + bytes[1..].iter().position(|&b| !is_name(b))?;
    (bytes[end] == b'$' && !bytes[1].is_ascii_digit()).then(|| &text[..=end])
}

fn inside_trigger(statement: &str) -> bool {
    let words: Vec<String> = statement
        .split_whitespace()
        .take(3)
        .map(str::to_ascii_uppercase)
        .collect();
    let trigger =
        words.first().is_some_and(|w| w == "CREATE") && words.iter().any(|w| w == "TRIGGER");
    let ended = statement
        .split_whitespace()
        .next_back()
        .is_some_and(|w| w.eq_ignore_ascii_case("END"));
    trigger && !ended
}

pub(super) fn end_of_line(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |n| from + n)
}

/// Whether a segment holds anything besides whitespace and comments.
fn has_code(segment: &str) -> bool {
    let mut rest = segment.trim_start();
    loop {
        if rest.starts_with('#') || rest.starts_with("-- ") || rest.starts_with("--\n") {
            rest = rest.find('\n').map_or("", |n| &rest[n..]);
        } else if rest.starts_with("/*") && !rest.starts_with("/*!") {
            rest = rest.find("*/").map_or("", |n| &rest[n + 2..]);
        } else {
            return !rest.is_empty() && rest != "--";
        }
        rest = rest.trim_start();
    }
}

/// The executable statements in `sql`, trimmed and without the separators.
pub fn split_statements(sql: &str, syntax: Syntax) -> Vec<&str> {
    segments(sql, syntax)
        .into_iter()
        .map(|r| sql[r].trim())
        .filter(|s| has_code(s))
        .collect()
}

/// The statement under the byte offset `cursor`; after the last `;`, or between
/// two, the preceding statement.
pub fn statement_at(sql: &str, cursor: usize, syntax: Syntax) -> Option<&str> {
    let mut previous = None;
    for range in segments(sql, syntax) {
        let statement = sql[range.clone()].trim();
        let code = has_code(statement);
        if cursor <= range.end {
            let before = &sql[range.start..cursor.max(range.start)];
            return if code && (before.trim() != "" || previous.is_none()) {
                Some(statement)
            } else {
                previous.or(code.then_some(statement))
            };
        }
        if code {
            previous = Some(statement);
        }
    }
    previous
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_outside_quotes_and_comments() {
        let sql = "SELECT ';' AS a; -- x; y\nSELECT `b;c`, \"d\\\";\" /* ; */;\n# ;\n";
        assert_eq!(
            split_statements(sql, Syntax::MySql),
            [
                "SELECT ';' AS a",
                "-- x; y\nSELECT `b;c`, \"d\\\";\" /* ; */"
            ]
        );
    }

    #[test]
    fn finds_statement_at_cursor() {
        let sql = "SELECT 1;\nSELECT 2;\n";
        assert_eq!(statement_at(sql, 3, Syntax::MySql), Some("SELECT 1"));
        assert_eq!(statement_at(sql, 9, Syntax::MySql), Some("SELECT 1"));
        assert_eq!(statement_at(sql, 14, Syntax::MySql), Some("SELECT 2"));
        assert_eq!(
            statement_at(sql, sql.len(), Syntax::MySql),
            Some("SELECT 2")
        );
        assert_eq!(statement_at("  ", 1, Syntax::MySql), None);
    }

    #[test]
    fn delimiter_lines_let_a_routine_hold_semicolons() {
        let script = "SELECT 0;\nDELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END//\n\
                      delimiter ;\nSELECT 3;\n";
        assert_eq!(
            split_statements(script, Syntax::MySql),
            [
                "SELECT 0",
                "CREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END",
                "SELECT 3"
            ]
        );
        // Strings that hold the delimiter, and a word that only begins like the directive.
        let odd = "DELIMITER $$\nSELECT '$$', 1$$\nSELECT delimiters FROM t;";
        assert_eq!(
            split_statements(odd, Syntax::MySql),
            ["SELECT '$$', 1", "SELECT delimiters FROM t;"]
        );
        // The cursor finds the routine, whole.
        let at = script.find("SELECT 2").unwrap();
        assert_eq!(
            statement_at(script, at, Syntax::MySql),
            Some("CREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END")
        );
        // Only MySQL has the directive.
        assert_eq!(
            split_statements("DELIMITER //\nSELECT 1;", Syntax::Postgres),
            ["DELIMITER //\nSELECT 1"]
        );
    }

    #[test]
    fn follows_each_dialect() {
        let function =
            "CREATE FUNCTION f() AS $body$ SELECT 1; $body$; SELECT '\\';--x;\nSELECT $1";
        assert_eq!(
            split_statements(function, Syntax::Postgres),
            [
                "CREATE FUNCTION f() AS $body$ SELECT 1; $body$",
                "SELECT '\\'",
                "--x;\nSELECT $1"
            ]
        );
        let trigger = "CREATE TRIGGER t AFTER INSERT ON a BEGIN DELETE FROM b; END; SELECT [a;b]";
        assert_eq!(
            split_statements(trigger, Syntax::Sqlite),
            [
                "CREATE TRIGGER t AFTER INSERT ON a BEGIN DELETE FROM b; END",
                "SELECT [a;b]"
            ]
        );
    }
}
