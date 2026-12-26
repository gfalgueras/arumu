//! The dialog that adds a row. An empty field takes the column's default.

use arumu_core::{CellValue, ColumnInfo, Value};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::tr;

pub struct NewRow(pub Vec<(String, CellValue)>);

struct Field {
    name: String,
    nullable: bool,
    input: Entity<InputState>,
    null: bool,
}

pub struct RowForm {
    fields: Vec<Field>,
    pub message: Option<SharedString>,
}

impl EventEmitter<NewRow> for RowForm {}

/// Keywords and calls are sent as SQL, so that `NOW()` can be typed.
fn typed_value(text: &str) -> CellValue {
    const KEYWORDS: [&str; 7] = [
        "CURRENT_TIMESTAMP",
        "CURRENT_DATE",
        "CURRENT_TIME",
        "DEFAULT",
        "TRUE",
        "FALSE",
        "NULL",
    ];
    let trimmed = text.trim();
    if KEYWORDS.iter().any(|k| trimmed.eq_ignore_ascii_case(k)) || text.contains('(') {
        CellValue::Expr(text.to_owned())
    } else if text == "''" {
        CellValue::Value(Value::text(""))
    } else {
        CellValue::Value(Value::text(text))
    }
}

/// Whether the server numbers the column by itself, so that a copy of a row should not repeat it.
pub fn counts_by_itself(column: &ColumnInfo) -> bool {
    let extra = column.extra.to_lowercase();
    extra.contains("auto_increment")
        || extra.contains("identity")
        || column
            .default
            .as_deref()
            .is_some_and(|d| d.starts_with("nextval("))
        || (column.primary_key && column.column_type.eq_ignore_ascii_case("integer"))
}

impl RowForm {
    /// A form that starts with the values of an existing row, except for what the server
    /// numbers by itself and what cannot be typed (binary values).
    pub fn new(
        columns: &[ColumnInfo],
        values: &[(String, Value)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fields = columns
            .iter()
            .filter(|c| c.generated.is_none())
            .map(|column| {
                let hint = match &column.default {
                    Some(default) => format!("{} = {default}", column.column_type),
                    None => column.column_type.clone(),
                };
                let copied = values
                    .iter()
                    .find(|(name, _)| *name == column.name)
                    .filter(|_| !counts_by_itself(column))
                    .map(|(_, value)| value);
                let text = match copied {
                    Some(Value::Text(text)) => text.to_string(),
                    _ => String::new(),
                };
                Field {
                    name: column.name.clone(),
                    nullable: column.nullable,
                    input: cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(hint)
                            .default_value(text)
                    }),
                    null: column.nullable && matches!(copied, Some(Value::Null)),
                }
            })
            .collect();
        RowForm {
            fields,
            message: None,
        }
    }

    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        let values = self
            .fields
            .iter()
            .filter_map(|field| {
                if field.null {
                    return Some((field.name.clone(), CellValue::Value(Value::Null)));
                }
                let text = field.input.read(cx).value();
                (!text.is_empty()).then(|| (field.name.clone(), typed_value(&text)))
            })
            .collect();
        cx.emit(NewRow(values));
    }

    #[cfg(test)]
    pub(crate) fn type_into(
        &mut self,
        name: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = self
            .fields
            .iter()
            .find(|f| f.name == name)
            .expect("a field");
        let text = text.to_owned();
        field
            .input
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }
}

impl Render for RowForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self
            .fields
            .iter()
            .enumerate()
            .map(|(index, field)| {
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(160.))
                            .text_sm()
                            .truncate()
                            .child(SharedString::from(field.name.clone())),
                    )
                    .child(div().flex_1().child(Input::new(&field.input)))
                    .child(div().w(px(70.)).children(field.nullable.then(|| {
                        Checkbox::new(("null", index))
                            .label("NULL")
                            .checked(field.null)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.fields[index].null = *checked;
                                cx.notify();
                            }))
                    })))
            })
            .collect();
        v_flex()
            .gap_3()
            .children(
                self.message
                    .clone()
                    .map(|m| div().text_color(cx.theme().danger).child(m)),
            )
            .child(
                v_flex()
                    .id("row-fields")
                    .gap_2()
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("insert-row")
                        .primary()
                        .label(tr("data.insert"))
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use arumu_core::ColumnInfo;

    use super::counts_by_itself;

    fn column(extra: &str, default: Option<&str>, key: bool, column_type: &str) -> ColumnInfo {
        ColumnInfo {
            name: "id".into(),
            column_type: column_type.into(),
            extra: extra.into(),
            default: default.map(str::to_owned),
            primary_key: key,
            ..Default::default()
        }
    }

    #[test]
    fn knows_which_columns_count_by_themselves() {
        assert!(counts_by_itself(&column(
            "auto_increment",
            None,
            true,
            "int"
        )));
        assert!(counts_by_itself(&column(
            "",
            Some("nextval('t_id_seq'::regclass)"),
            true,
            "integer"
        )));
        assert!(counts_by_itself(&column(
            "GENERATED BY DEFAULT AS IDENTITY",
            None,
            true,
            "integer"
        )));
        // A SQLite integer key is the row id.
        assert!(counts_by_itself(&column("", None, true, "INTEGER")));
        assert!(!counts_by_itself(&column("", None, true, "int")));
        assert!(!counts_by_itself(&column("", None, false, "INTEGER")));
    }
}
