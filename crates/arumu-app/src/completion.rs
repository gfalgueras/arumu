//! Completes keywords, table names and column names in the SQL editor.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{App, Task, Window};
use gpui_component::input::{CompletionProvider, Rope, RopeExt as _};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Range, TextEdit,
};

/// Table names and their columns, for the database queries run against.
pub type Schema = Rc<RefCell<Vec<(String, Vec<String>)>>>;

const MAX_ITEMS: usize = 100;
/// Longer than any identifier and the table name before it.
const LOOK_BACK: usize = 200;

const KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "JOIN",
    "LEFT", "RIGHT", "INNER", "OUTER", "ON", "GROUP", "BY", "ORDER", "HAVING", "LIMIT", "OFFSET",
    "AND", "OR", "NOT", "NULL", "IS", "IN", "LIKE", "BETWEEN", "EXISTS", "DISTINCT", "AS", "CASE",
    "WHEN", "THEN", "ELSE", "END", "UNION", "ALL", "ASC", "DESC", "CREATE", "ALTER", "DROP",
    "TABLE", "INDEX", "VIEW", "DATABASE", "EXPLAIN", "SHOW", "COUNT", "SUM", "AVG", "MIN", "MAX",
];

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// What can follow `before`, the text up to the cursor, and how many bytes of
/// it each suggestion replaces.
pub(crate) fn suggest(
    schema: &[(String, Vec<String>)],
    before: &str,
) -> (usize, Vec<(String, CompletionItemKind)>) {
    let start = before
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_word(c))
        .last()
        .map_or(before.len(), |(i, _)| i);
    let prefix = before[start..].to_lowercase();
    let qualifier = before[..start].strip_suffix('.').map(|head| {
        let head = head.trim_end_matches('`');
        let start = head
            .char_indices()
            .rev()
            .take_while(|&(_, c)| is_word(c))
            .last()
            .map_or(head.len(), |(i, _)| i);
        &head[start..]
    });
    if prefix.is_empty() && qualifier.is_none() {
        return (0, Vec::new());
    }

    let starts = |name: &str| name.to_lowercase().starts_with(&prefix);
    let mut items = Vec::new();
    let columns_of = schema
        .iter()
        .find(|(table, _)| qualifier.is_some_and(|q| table.eq_ignore_ascii_case(q)));
    match columns_of {
        Some((_, columns)) => {
            items.extend(
                columns
                    .iter()
                    .filter(|c| starts(c))
                    .map(|c| (c.clone(), CompletionItemKind::FIELD)),
            );
        }
        // After an alias, any column may be meant.
        None => {
            let columns = schema.iter().flat_map(|(_, columns)| columns);
            let mut names: Vec<&String> = columns.filter(|c| starts(c)).collect();
            names.sort();
            names.dedup();
            if qualifier.is_none() {
                items.extend(
                    KEYWORDS
                        .iter()
                        .filter(|k| starts(k))
                        .map(|k| ((*k).to_owned(), CompletionItemKind::KEYWORD)),
                );
                items.extend(
                    schema
                        .iter()
                        .filter(|(table, _)| starts(table))
                        .map(|(table, _)| (table.clone(), CompletionItemKind::CLASS)),
                );
            }
            items.extend(
                names
                    .into_iter()
                    .map(|c| (c.clone(), CompletionItemKind::FIELD)),
            );
        }
    }
    // Nothing to offer once the word is already complete.
    if items.len() == 1 && items[0].0.to_lowercase() == prefix {
        items.clear();
    }
    items.truncate(MAX_ITEMS);
    (before.len() - start, items)
}

pub struct SqlCompletions(pub Schema);

impl CompletionProvider for SqlCompletions {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        // Back to a character boundary.
        let mut from = offset.saturating_sub(LOOK_BACK);
        while from > 0 && !text.is_char_boundary(from) {
            from -= 1;
        }
        let before = text.slice(from..offset).to_string();
        let (replaced, items) = suggest(&self.0.borrow(), &before);
        let range = Range {
            start: text.offset_to_position(offset - replaced),
            end: text.offset_to_position(offset),
        };
        let items = items
            .into_iter()
            .map(|(label, kind)| CompletionItem {
                kind: Some(kind),
                filter_text: Some(before[before.len() - replaced..].to_owned()),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                    range,
                    new_text: label.clone(),
                })),
                label,
                ..Default::default()
            })
            .collect();
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text
            .chars()
            .last()
            .is_some_and(|c| is_word(c) || c == '.')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_by_context() {
        let schema = vec![
            (
                "people".to_owned(),
                vec!["id".to_owned(), "name".to_owned()],
            ),
            ("pets".to_owned(), vec!["id".to_owned()]),
        ];
        let labels = |before: &str| -> Vec<String> {
            suggest(&schema, before)
                .1
                .into_iter()
                .map(|i| i.0)
                .collect()
        };
        assert_eq!(labels("SELECT * FROM pe"), ["people", "pets"]);
        assert_eq!(labels("SELECT `people`."), ["id", "name"]);
        assert_eq!(labels("SELECT p.na"), ["name"]);
        assert_eq!(suggest(&schema, "SEL").0, 3);
        assert!(labels("SELECT ").is_empty());
    }
}
