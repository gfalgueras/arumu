//! Edits to the text of a script that the editor asks for: commenting lines and tidying a query.

use std::ops::Range;

use super::Syntax;

/// What replaces a stretch of the text, and what is selected afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub replacement: String,
    pub selection: Range<usize>,
}

/// The script laid out with a clause on each line and the keywords in capitals. Only blanks and
/// the case of keywords change; strings, names and comments are kept as they are.
pub fn format(sql: &str, syntax: Syntax) -> String {
    let options = sqlformat::FormatOptions {
        uppercase: Some(true),
        dialect: match syntax {
            Syntax::Postgres => sqlformat::Dialect::PostgreSql,
            _ => sqlformat::Dialect::Generic,
        },
        ..Default::default()
    };
    sqlformat::format(sql, &sqlformat::QueryParams::None, &options)
}

/// Comments out the lines the selection touches with `-- `, or takes the comment off when every
/// one of them has it. A line the selection only reaches the start of does not count. `None`
/// when there is nothing to comment (blank lines only).
pub fn toggle_comment(text: &str, selection: Range<usize>) -> Option<Edit> {
    let start = selection.start.min(text.len());
    let mut end = selection.end.clamp(start, text.len());
    // A selection that ends where a line begins stops short of that line.
    if end > start && text[..end].ends_with('\n') {
        end -= 1;
    }
    let from = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let to = text[end..].find('\n').map_or(text.len(), |i| end + i);
    let lines: Vec<&str> = text[from..to].split('\n').collect();
    let used = || lines.iter().filter(|l| !l.trim().is_empty());
    used().next()?;

    let indent = |line: &str| line.len() - line.trim_start().len();
    let commented = used().all(|l| l[indent(l)..].starts_with("--"));
    let replaced: Vec<String> = if commented {
        lines
            .iter()
            .map(|line| {
                let at = indent(line);
                let body = line[at..].strip_prefix("--");
                match body {
                    Some(body) => {
                        format!("{}{}", &line[..at], body.strip_prefix(' ').unwrap_or(body))
                    }
                    None => (*line).to_owned(),
                }
            })
            .collect()
    } else {
        // At the shallowest indentation, so the comments line up.
        let column = used().map(|l| indent(l)).min().unwrap_or(0);
        lines
            .iter()
            .map(|line| {
                if line.trim().is_empty() {
                    (*line).to_owned()
                } else {
                    format!("{}-- {}", &line[..column], &line[column..])
                }
            })
            .collect()
    };
    let replacement = replaced.join("\n");
    let selection = from..from + replacement.len();
    Some(Edit {
        range: from..to,
        replacement,
        selection,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, selection: Range<usize>) -> String {
        let edit = toggle_comment(text, selection).expect("something to comment");
        format!(
            "{}{}{}",
            &text[..edit.range.start],
            edit.replacement,
            &text[edit.range.end..]
        )
    }

    /// What the text says, whatever its blanks and the case of its words outside strings.
    fn words(sql: &str) -> String {
        let mut out = String::new();
        let mut quote: Option<char> = None;
        for c in sql.chars() {
            match (quote, c) {
                (Some(q), c) if c == q => {
                    quote = None;
                    out.push(c);
                }
                (Some(_), c) => out.push(c),
                (None, '\'' | '"' | '`') => {
                    quote = Some(c);
                    out.push(c);
                }
                (None, c) if c.is_whitespace() => {}
                (None, c) => out.extend(c.to_lowercase()),
            }
        }
        out
    }

    #[test]
    fn formatting_changes_the_layout_and_nothing_else() {
        let samples = [
            (
                "select a,b from t where x=1 and y='a  b' order by a",
                Syntax::MySql,
            ),
            (
                "SELECT `my col`, count(*) FROM `db`.`t` GROUP BY 1 HAVING count(*) > 2",
                Syntax::MySql,
            ),
            (
                "select id::int, 'it''s' from t -- note\nwhere id>1",
                Syntax::Postgres,
            ),
            (
                "insert into t (a, b) values (1, 'x'), (2, 'y'); update t set a=2 where b='x'",
                Syntax::Sqlite,
            ),
            (
                "select * from a join b on a.id=b.id left join c on c.id=b.id",
                Syntax::MySql,
            ),
        ];
        for (sql, syntax) in samples {
            let formatted = format(sql, syntax);
            assert_eq!(words(&formatted), words(sql), "{sql}\n=>\n{formatted}");
            assert!(formatted.contains('\n'), "{formatted}");
        }
        let formatted = format("select a from t where x = 1", Syntax::MySql);
        assert!(formatted.starts_with("SELECT"), "{formatted}");
        assert!(formatted.contains("\nFROM"), "{formatted}");
        // A string keeps its case and spaces.
        assert!(format("select 'from  Where'", Syntax::MySql).contains("'from  Where'"));
    }

    #[test]
    fn comments_and_uncomments_lines() {
        // The line the cursor is on, with the cursor anywhere in it.
        assert_eq!(
            apply("SELECT 1;\nSELECT 2;", 3..3),
            "-- SELECT 1;\nSELECT 2;"
        );
        // Every line touched, at the shallowest indentation, blank ones left alone.
        let text = "  a\n\n    b\nc";
        assert_eq!(apply(text, 0..text.len()), "--   a\n\n--     b\n-- c");
        let text = "  a\n    b";
        assert_eq!(apply(text, 0..text.len()), "  -- a\n  --   b");
        // Taking it off needs every line to have it.
        assert_eq!(apply("-- a\n-- b", 0..9), "a\nb");
        assert_eq!(apply("  --a\n  -- b", 0..12), "  a\n  b");
        assert_eq!(apply("-- a\nb", 0..6), "-- -- a\n-- b");
        // The line a selection only reaches the start of is not touched.
        assert_eq!(apply("a\nb\nc", 0..4), "-- a\n-- b\nc");
        // Nothing to do on blank lines.
        assert!(toggle_comment("  \n\n", 0..3).is_none());
        // Works past multi-byte text.
        assert_eq!(apply("é1\né2", 4..4), "é1\n-- é2");
    }
}
