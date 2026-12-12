//! Chooses which table column each CSV column goes to.

use arumu_core::Value;
use arumu_core::transfer::CsvFile;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::select::{SearchableVec, Select, SelectState};
use gpui_component::{ActiveTheme as _, IndexPath, h_flex, v_flex};

use crate::tr;

const PREVIEW_ROWS: usize = 3;

pub struct Import {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

type Choice = Entity<SelectState<SearchableVec<SharedString>>>;

pub struct ImportDialog {
    file: CsvFile,
    table_columns: Vec<String>,
    choices: Vec<Choice>,
    pub message: Option<SharedString>,
}

impl EventEmitter<Import> for ImportDialog {}

impl ImportDialog {
    pub fn new(
        file: CsvFile,
        table_columns: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The first option skips the CSV column.
        let mut options = vec![tr("import.skip")];
        options.extend(table_columns.iter().map(|c| SharedString::from(c.clone())));
        let choices = file
            .match_columns(&table_columns)
            .into_iter()
            .map(|target| {
                let index = target
                    .and_then(|t| table_columns.iter().position(|c| *c == t))
                    .map_or(0, |i| i + 1);
                let options = SearchableVec::new(options.clone());
                cx.new(|cx| SelectState::new(options, Some(IndexPath::new(index)), window, cx))
            })
            .collect();
        ImportDialog {
            file,
            table_columns,
            choices,
            message: None,
        }
    }

    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<Option<String>> = self
            .choices
            .iter()
            .map(|choice| {
                let row = choice.read(cx).selected_index(cx).map_or(0, |i| i.row);
                row.checked_sub(1)
                    .and_then(|i| self.table_columns.get(i).cloned())
            })
            .collect();
        let (columns, rows) = self.file.mapped(&targets);
        let repeated = columns
            .iter()
            .enumerate()
            .any(|(i, c)| columns[..i].contains(c));
        if columns.is_empty() || rows.is_empty() || repeated {
            self.message = Some(tr("import.invalid"));
            cx.notify();
            return;
        }
        cx.emit(Import { columns, rows });
    }
}

impl Render for ImportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self
            .file
            .header
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let sample: Vec<&str> = self
                    .file
                    .records
                    .iter()
                    .take(PREVIEW_ROWS)
                    .map(|r| r.get(index).map_or("", String::as_str))
                    .collect();
                h_flex()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .truncate()
                                    .child(SharedString::from(name.clone())),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(SharedString::from(sample.join(" · "))),
                            ),
                    )
                    .child("→")
                    .child(div().w(px(220.)).child(Select::new(&self.choices[index])))
            })
            .collect();
        let count = self.file.records.len();
        v_flex()
            .gap_3()
            .children(
                self.message
                    .clone()
                    .map(|m| div().text_color(cx.theme().danger).child(m)),
            )
            .child(
                v_flex()
                    .id("import-columns")
                    .gap_2()
                    .max_h(px(380.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .child(rust_i18n::t!("query.rows", count = count).to_string()),
                    )
                    .child(
                        Button::new("import")
                            .primary()
                            .label(tr("import.run"))
                            .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                    ),
            )
    }
}
