//! What a column's default is, told apart so that it can be chosen rather than typed with its
//! quotes: nothing, `NULL`, a piece of text, or an expression.

/// The default of a column, as the person picks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultKind {
    /// The column has no default.
    Nothing,
    Null,
    /// A string, which gets its quotes when it is written.
    Text,
    /// SQL as typed: a number, `CURRENT_TIMESTAMP`, `(uuid())`.
    Expression,
}

pub const KINDS: [DefaultKind; 4] = [
    DefaultKind::Nothing,
    DefaultKind::Null,
    DefaultKind::Text,
    DefaultKind::Expression,
];

impl DefaultKind {
    pub fn label(self) -> &'static str {
        match self {
            DefaultKind::Nothing => "schema.default_none",
            DefaultKind::Null => "schema.default_null",
            DefaultKind::Text => "schema.default_text",
            DefaultKind::Expression => "schema.default_expression_kind",
        }
    }
}

/// The kind of a default as the column has it, and what is typed for it: the text without its
/// quotes, or the expression as it is. A string with a backslash in it stays an expression,
/// since engines differ in what a backslash means, and the expression is kept as written.
pub fn classify(default: Option<&str>) -> (DefaultKind, String) {
    let Some(default) = default.map(str::trim) else {
        return (DefaultKind::Nothing, String::new());
    };
    if default.is_empty() {
        return (DefaultKind::Nothing, String::new());
    }
    if default.eq_ignore_ascii_case("NULL") {
        return (DefaultKind::Null, String::new());
    }
    if let Some(inner) = default
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
        && !inner.contains('\\')
        // Inside the quotes, every quote comes doubled.
        && inner.replace("''", "").find('\'').is_none()
    {
        return (DefaultKind::Text, inner.replace("''", "'"));
    }
    (DefaultKind::Expression, default.to_owned())
}

/// The default to write for what was picked and typed, or `None` for no default. MySQL reads a
/// backslash in a string as an escape, so it is doubled where `backslashes` says so.
pub fn compose(kind: DefaultKind, typed: &str, backslashes: bool) -> Option<String> {
    match kind {
        DefaultKind::Nothing => None,
        DefaultKind::Null => Some("NULL".to_owned()),
        DefaultKind::Text => {
            let mut text = typed.replace('\'', "''");
            if backslashes {
                text = text.replace('\\', "\\\\");
            }
            Some(format!("'{text}'"))
        }
        DefaultKind::Expression => {
            let typed = typed.trim();
            (!typed.is_empty()).then(|| typed.to_owned())
        }
    }
}

/// `extra` with the `ON UPDATE` clause of a column put in or taken out. A clause that is there
/// stays as it is when `on` is set, whatever it says.
pub fn with_on_update(extra: &str, on: bool) -> String {
    let lower = extra.to_ascii_lowercase();
    match (lower.find("on update"), on) {
        (Some(at), false) => extra[..at].trim().to_owned(),
        (None, true) => format!("{extra} on update CURRENT_TIMESTAMP")
            .trim()
            .to_owned(),
        _ => extra.to_owned(),
    }
}

/// Whether `extra` has an `ON UPDATE` clause.
pub fn has_on_update(extra: &str) -> bool {
    extra.to_ascii_lowercase().contains("on update")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_the_kinds_of_default_apart() {
        assert_eq!(classify(None), (DefaultKind::Nothing, String::new()));
        assert_eq!(classify(Some("  ")), (DefaultKind::Nothing, String::new()));
        assert_eq!(classify(Some("null")), (DefaultKind::Null, String::new()));
        assert_eq!(classify(Some("'abc'")), (DefaultKind::Text, "abc".into()));
        assert_eq!(classify(Some("''")), (DefaultKind::Text, String::new()));
        assert_eq!(
            classify(Some("'it''s'")),
            (DefaultKind::Text, "it's".into())
        );
        assert_eq!(classify(Some("0")), (DefaultKind::Expression, "0".into()));
        assert_eq!(
            classify(Some("CURRENT_TIMESTAMP")),
            (DefaultKind::Expression, "CURRENT_TIMESTAMP".into())
        );
        // Not one string, or one with a backslash: kept as written.
        assert_eq!(
            classify(Some("'a' || 'b'")),
            (DefaultKind::Expression, "'a' || 'b'".into())
        );
        assert_eq!(
            classify(Some("'a\\nb'")),
            (DefaultKind::Expression, "'a\\nb'".into())
        );
    }

    #[test]
    fn writes_what_was_chosen() {
        let write = |kind, typed: &str| compose(kind, typed, true);
        assert_eq!(write(DefaultKind::Nothing, "x"), None);
        assert_eq!(write(DefaultKind::Null, "x"), Some("NULL".into()));
        assert_eq!(write(DefaultKind::Text, "it's"), Some("'it''s'".into()));
        assert_eq!(write(DefaultKind::Text, "a\\b"), Some("'a\\\\b'".into()));
        assert_eq!(
            compose(DefaultKind::Text, "a\\b", false),
            Some("'a\\b'".into())
        );
        assert_eq!(write(DefaultKind::Text, ""), Some("''".into()));
        assert_eq!(write(DefaultKind::Expression, " 42 "), Some("42".into()));
        assert_eq!(write(DefaultKind::Expression, " "), None);
        // What is written is what was read.
        for typed in ["", "abc", "it's", "''", "a b"] {
            let written = compose(DefaultKind::Text, typed, false);
            assert_eq!(
                classify(written.as_deref()),
                (DefaultKind::Text, typed.to_owned())
            );
        }
    }

    #[test]
    fn puts_the_on_update_clause_in_and_out() {
        assert!(!has_on_update("auto_increment"));
        assert!(has_on_update(
            "DEFAULT_GENERATED on update CURRENT_TIMESTAMP"
        ));
        assert_eq!(with_on_update("", true), "on update CURRENT_TIMESTAMP");
        assert_eq!(
            with_on_update("DEFAULT_GENERATED", true),
            "DEFAULT_GENERATED on update CURRENT_TIMESTAMP"
        );
        assert_eq!(
            with_on_update("DEFAULT_GENERATED on update CURRENT_TIMESTAMP", false),
            "DEFAULT_GENERATED"
        );
        // One that is there stays, as written.
        assert_eq!(
            with_on_update("on update CURRENT_TIMESTAMP(6)", true),
            "on update CURRENT_TIMESTAMP(6)"
        );
        assert_eq!(with_on_update("auto_increment", false), "auto_increment");
    }
}
