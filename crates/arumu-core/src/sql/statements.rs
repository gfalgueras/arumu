use std::ops::Range;

/// Byte ranges of the `;`-separated statements in `sql`, untrimmed. Semicolons
/// inside strings, quoted identifiers and comments do not split.
fn segments(sql: &str) -> Vec<Range<usize>> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                i += 1;
                // A doubled quote closes and immediately reopens, which is fine.
                while i < bytes.len() && bytes[i] != quote {
                    i += if bytes[i] == b'\\' && quote != b'`' {
                        2
                    } else {
                        1
                    };
                }
            }
            b'#' => i = end_of_line(bytes, i),
            b'-' if bytes.get(i + 1) == Some(&b'-')
                && bytes.get(i + 2).is_none_or(u8::is_ascii_whitespace) =>
            {
                i = end_of_line(bytes, i)
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = sql[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |n| i + 2 + n + 1);
            }
            b';' => {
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

fn end_of_line(bytes: &[u8], from: usize) -> usize {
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
pub fn split_statements(sql: &str) -> Vec<&str> {
    segments(sql)
        .into_iter()
        .map(|r| sql[r].trim())
        .filter(|s| has_code(s))
        .collect()
}

/// The statement under the byte offset `cursor`; after the last `;`, or between
/// two, the preceding statement.
pub fn statement_at(sql: &str, cursor: usize) -> Option<&str> {
    let mut previous = None;
    for range in segments(sql) {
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
            split_statements(sql),
            [
                "SELECT ';' AS a",
                "-- x; y\nSELECT `b;c`, \"d\\\";\" /* ; */"
            ]
        );
    }

    #[test]
    fn finds_statement_at_cursor() {
        let sql = "SELECT 1;\nSELECT 2;\n";
        assert_eq!(statement_at(sql, 3), Some("SELECT 1"));
        assert_eq!(statement_at(sql, 9), Some("SELECT 1"));
        assert_eq!(statement_at(sql, 14), Some("SELECT 2"));
        assert_eq!(statement_at(sql, sql.len()), Some("SELECT 2"));
        assert_eq!(statement_at("  ", 1), None);
    }
}
