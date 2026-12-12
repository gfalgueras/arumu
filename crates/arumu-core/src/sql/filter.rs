/// How the table filter box should be applied.
#[derive(Debug, PartialEq, Eq)]
pub enum Filter<'a> {
    None,
    /// A condition to place after `WHERE`, injected verbatim.
    Raw(&'a str),
    /// Free text to `LIKE`-match against every column.
    Search(&'a str),
}

const RAW_SQL_MARKERS: &[&str] = &[
    "=",
    ">",
    "<",
    " like ",
    " is null",
    " is not null",
    " between ",
    " in (",
];

/// The box doubles as a `WHERE` editor, so this guesses. It is lossy: searching
/// for text such as `a=b` is treated as SQL.
pub fn parse_filter(input: &str) -> Filter<'_> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Filter::None;
    }
    if let Some(head) = trimmed.get(..6)
        && head.eq_ignore_ascii_case("where ")
    {
        return Filter::Raw(trimmed[6..].trim());
    }
    let lower = trimmed.to_ascii_lowercase();
    if RAW_SQL_MARKERS.iter().any(|m| lower.contains(m)) {
        Filter::Raw(trimmed)
    } else {
        Filter::Search(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_input() {
        assert_eq!(parse_filter("  "), Filter::None);
        assert_eq!(parse_filter("alice"), Filter::Search("alice"));
        assert_eq!(parse_filter("id > 3"), Filter::Raw("id > 3"));
        assert_eq!(parse_filter("WHERE active"), Filter::Raw("active"));
        assert_eq!(parse_filter("ñandú"), Filter::Search("ñandú"));
    }
}
