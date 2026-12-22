//! A declared column type, taken apart the way the Electron editor showed it: the type, its
//! length, and whether it is unsigned. `split` and `join` give back the text they were given.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeParts {
    /// `varchar`, `int`, `double precision`: as written.
    pub base: String,
    /// What is between the parentheses: `255`, `10,2`, `'a','b'`.
    pub length: String,
    pub unsigned: bool,
    /// What follows and is not `unsigned`: `zerofill`, `with time zone`.
    pub tail: String,
}

/// Splits `int(11) unsigned`, `varchar(255)`, `timestamp(3) with time zone`.
pub fn split(declared: &str) -> TypeParts {
    let declared = declared.trim();
    let (base, length, rest) = match (declared.find('('), declared.rfind(')')) {
        (Some(open), Some(close)) if open < close => (
            declared[..open].trim(),
            declared[open + 1..close].trim(),
            declared[close + 1..].trim(),
        ),
        _ => ("", "", declared),
    };
    // Without parentheses the whole text is the type, and the words after it are the tail.
    let (base, rest) = if base.is_empty() {
        let mut words = rest.split_whitespace();
        let mut base: Vec<&str> = Vec::new();
        let mut tail: Vec<&str> = Vec::new();
        for word in words.by_ref() {
            let lower = word.to_ascii_lowercase();
            if lower == "unsigned" || lower == "zerofill" || !tail.is_empty() {
                tail.push(word);
            } else {
                base.push(word);
            }
        }
        (base.join(" "), tail.join(" "))
    } else {
        (base.to_owned(), rest.to_owned())
    };
    let mut unsigned = false;
    let mut tail: Vec<&str> = Vec::new();
    for word in rest.split_whitespace() {
        if word.eq_ignore_ascii_case("unsigned") && !unsigned {
            unsigned = true;
        } else {
            tail.push(word);
        }
    }
    TypeParts {
        base,
        length: length.to_owned(),
        unsigned,
        tail: tail.join(" "),
    }
}

/// The inverse of [`split`].
pub fn join(parts: &TypeParts) -> String {
    let mut declared = parts.base.clone();
    if !parts.length.is_empty() {
        declared.push_str(&format!("({})", parts.length));
    }
    if parts.unsigned {
        declared.push_str(" unsigned");
    }
    if !parts.tail.is_empty() {
        declared.push(' ');
        declared.push_str(&parts.tail);
    }
    declared
}

/// The type to declare when `picked` was chosen from the list for a column that had `had`:
/// the spelling and the tail it had if the type did not change, lowercase otherwise.
pub fn compose(had: &TypeParts, picked: &str, length: &str, unsigned: bool) -> String {
    let same = picked.eq_ignore_ascii_case(&had.base);
    join(&TypeParts {
        base: if same {
            had.base.clone()
        } else {
            picked.to_lowercase()
        },
        length: length.to_owned(),
        unsigned,
        tail: if same {
            had.tail.clone()
        } else {
            String::new()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_joins_what_engines_declare() {
        for declared in [
            "varchar(255)",
            "int",
            "int(11) unsigned",
            "int unsigned",
            "decimal(10,2) unsigned zerofill",
            "double precision",
            "character varying(255)",
            "timestamp(3) with time zone",
            "timestamp with time zone",
            "enum('a','b)')",
            "bigint unsigned",
        ] {
            assert_eq!(join(&split(declared)), declared, "{declared}");
        }
    }

    #[test]
    fn keeps_the_spelling_unless_the_type_changes() {
        let had = split("INT(11) unsigned zerofill");
        // Nothing touched: the same text, even to the case.
        assert_eq!(
            compose(&had, "INT", "11", true),
            "INT(11) unsigned zerofill"
        );
        // A new length, or no longer unsigned.
        assert_eq!(compose(&had, "INT", "5", true), "INT(5) unsigned zerofill");
        assert_eq!(compose(&had, "INT", "11", false), "INT(11) zerofill");
        // Another type starts afresh, in lowercase, without what only the old one had.
        assert_eq!(compose(&had, "BIGINT", "", false), "bigint");
        assert_eq!(compose(&split("varchar(255)"), "TEXT", "", false), "text");
        // A type outside the list that is kept.
        let had = split("timestamp(3) with time zone");
        assert_eq!(
            compose(&had, "TIMESTAMP", "3", false),
            "timestamp(3) with time zone"
        );
    }

    #[test]
    fn reads_the_parts() {
        let parts = split("int(11) UNSIGNED");
        assert_eq!(parts.base, "int");
        assert_eq!(parts.length, "11");
        assert!(parts.unsigned);
        assert_eq!(parts.tail, "");

        let parts = split("decimal(10,2) unsigned zerofill");
        assert_eq!(
            (parts.base.as_str(), parts.length.as_str()),
            ("decimal", "10,2")
        );
        assert!(parts.unsigned);
        assert_eq!(parts.tail, "zerofill");

        let parts = split("double precision");
        assert_eq!(parts.base, "double precision");
        assert!(!parts.unsigned);
    }
}
