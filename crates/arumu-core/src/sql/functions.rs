//! The functions of each engine, to pick from a menu while writing a query.

use super::Syntax;

/// What a group of functions is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Number,
    Date,
    Aggregate,
    Control,
    Json,
}

/// The functions of `syntax`, by kind.
pub fn functions(syntax: Syntax) -> Vec<(Kind, &'static [&'static str])> {
    match syntax {
        Syntax::MySql => vec![
            (
                Kind::Text,
                &[
                    "CONCAT",
                    "SUBSTRING",
                    "REPLACE",
                    "LOWER",
                    "UPPER",
                    "TRIM",
                    "LENGTH",
                    "CHAR_LENGTH",
                    "LEFT",
                    "RIGHT",
                    "LPAD",
                    "RPAD",
                    "REVERSE",
                    "LOCATE",
                ][..],
            ),
            (
                Kind::Number,
                &[
                    "ABS", "ROUND", "FLOOR", "CEIL", "MOD", "POWER", "SQRT", "RAND", "TRUNCATE",
                ][..],
            ),
            (
                Kind::Date,
                &[
                    "NOW",
                    "CURDATE",
                    "CURTIME",
                    "DATE_ADD",
                    "DATE_SUB",
                    "DATEDIFF",
                    "DATE_FORMAT",
                    "YEAR",
                    "MONTH",
                    "DAY",
                    "UNIX_TIMESTAMP",
                ][..],
            ),
            (
                Kind::Aggregate,
                &["COUNT", "SUM", "AVG", "MIN", "MAX", "GROUP_CONCAT"][..],
            ),
            (
                Kind::Control,
                &["IF", "IFNULL", "COALESCE", "NULLIF", "CAST", "UUID"][..],
            ),
            (
                Kind::Json,
                &["JSON_EXTRACT", "JSON_OBJECT", "JSON_ARRAY", "JSON_UNQUOTE"][..],
            ),
        ],
        Syntax::Postgres => vec![
            (
                Kind::Text,
                &[
                    "CONCAT",
                    "SUBSTRING",
                    "REPLACE",
                    "LOWER",
                    "UPPER",
                    "TRIM",
                    "LENGTH",
                    "LEFT",
                    "RIGHT",
                    "LPAD",
                    "RPAD",
                    "SPLIT_PART",
                    "REGEXP_REPLACE",
                    "INITCAP",
                ][..],
            ),
            (
                Kind::Number,
                &[
                    "ABS", "ROUND", "FLOOR", "CEIL", "MOD", "POWER", "SQRT", "RANDOM", "TRUNC",
                ][..],
            ),
            (
                Kind::Date,
                &[
                    "NOW",
                    "CURRENT_DATE",
                    "CURRENT_TIMESTAMP",
                    "DATE_TRUNC",
                    "EXTRACT",
                    "AGE",
                    "TO_CHAR",
                    "TO_DATE",
                    "TO_TIMESTAMP",
                ][..],
            ),
            (
                Kind::Aggregate,
                &[
                    "COUNT",
                    "SUM",
                    "AVG",
                    "MIN",
                    "MAX",
                    "STRING_AGG",
                    "ARRAY_AGG",
                ][..],
            ),
            (
                Kind::Control,
                &["COALESCE", "NULLIF", "GREATEST", "LEAST", "CAST"][..],
            ),
            (
                Kind::Json,
                &[
                    "JSONB_BUILD_OBJECT",
                    "JSONB_AGG",
                    "JSONB_EXTRACT_PATH_TEXT",
                    "TO_JSONB",
                ][..],
            ),
        ],
        Syntax::Sqlite => vec![
            (
                Kind::Text,
                &[
                    "LENGTH", "LOWER", "UPPER", "TRIM", "SUBSTR", "REPLACE", "INSTR", "PRINTF",
                ][..],
            ),
            (Kind::Number, &["ABS", "ROUND", "RANDOM", "MAX", "MIN"][..]),
            (
                Kind::Date,
                &[
                    "DATE",
                    "TIME",
                    "DATETIME",
                    "STRFTIME",
                    "JULIANDAY",
                    "UNIXEPOCH",
                ][..],
            ),
            (
                Kind::Aggregate,
                &["COUNT", "SUM", "AVG", "MIN", "MAX", "GROUP_CONCAT"][..],
            ),
            (
                Kind::Control,
                &["IFNULL", "COALESCE", "NULLIF", "IIF", "TYPEOF", "CAST"][..],
            ),
            (
                Kind::Json,
                &[
                    "JSON_EXTRACT",
                    "JSON_OBJECT",
                    "JSON_ARRAY",
                    "JSON_GROUP_ARRAY",
                ][..],
            ),
        ],
    }
}

/// Functions written without arguments, and without parentheses where the engine allows.
const WITHOUT_ARGUMENTS: [&str; 10] = [
    "NOW",
    "CURDATE",
    "CURTIME",
    "RAND",
    "RANDOM",
    "UUID",
    "CURRENT_DATE",
    "CURRENT_TIMESTAMP",
    "UNIXEPOCH",
    "CURRENT_TIME",
];

/// The text to write for a function, and how many characters before its end the cursor goes: in
/// the parentheses of one that takes arguments.
pub fn snippet(name: &str) -> (String, usize) {
    match name {
        "CURRENT_DATE" | "CURRENT_TIMESTAMP" | "CURRENT_TIME" => (name.to_owned(), 0),
        _ if WITHOUT_ARGUMENTS.contains(&name) => (format!("{name}()"), 0),
        _ => (format!("{name}()"), 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_functions_and_says_where_the_cursor_goes() {
        for syntax in [Syntax::MySql, Syntax::Postgres, Syntax::Sqlite] {
            let kinds = functions(syntax);
            assert_eq!(kinds.len(), 6);
            assert!(kinds.iter().all(|(_, names)| !names.is_empty()));
            assert!(kinds.iter().any(|(_, names)| names.contains(&"COUNT")));
        }
        assert_eq!(snippet("LOWER"), ("LOWER()".to_owned(), 1));
        assert_eq!(snippet("NOW"), ("NOW()".to_owned(), 0));
        assert_eq!(snippet("CURRENT_DATE"), ("CURRENT_DATE".to_owned(), 0));
    }
}
