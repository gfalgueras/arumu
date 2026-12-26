//! Adding a row to a table for each of several files: the contents in one column and, if wanted,
//! the name in another.

use std::path::PathBuf;

use arumu_core::transfer::file_rows;
use arumu_core::{ColumnInfo, Connection, Value};
use gpui::{
    Context, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::select::Select;
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};

use crate::structure_forms::{Choice, choice, field, selected};
use crate::{backend, tr};

pub struct InsertFiles {
    driver: Connection,
    database: String,
    table: String,
    columns: Vec<ColumnInfo>,
    paths: Vec<PathBuf>,
    content: Choice,
    /// The first choice is no column.
    name: Choice,
    running: bool,
    /// How many rows were added, or what went wrong.
    pub(crate) outcome: Option<std::result::Result<u64, SharedString>>,
}

impl InsertFiles {
    pub fn new(
        driver: Connection,
        database: String,
        table: String,
        columns: Vec<ColumnInfo>,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let names: Vec<SharedString> = columns.iter().map(|c| c.name.clone().into()).collect();
        // The contents most likely go to a column that holds bytes.
        let first_binary = columns
            .iter()
            .position(|c| arumu_core::search::is_binary(&c.column_type))
            .unwrap_or(0);
        let mut with_none = vec![SharedString::from("—")];
        with_none.extend(names.iter().cloned());
        InsertFiles {
            content: choice(names, first_binary, window, cx),
            name: choice(with_none, 0, window, cx),
            driver,
            database,
            table,
            columns,
            paths,
            running: false,
            outcome: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn pick(
        &mut self,
        content: usize,
        name: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (choice, index) in [(&self.content, content), (&self.name, name)] {
            choice.update(cx, |select, cx| {
                select.set_selected_index(Some(gpui_component::IndexPath::new(index)), window, cx)
            });
        }
    }

    pub(crate) fn insert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(content) = self.columns.get(selected(&self.content, cx)).cloned() else {
            return;
        };
        let name = selected(&self.name, cx)
            .checked_sub(1)
            .and_then(|i| self.columns.get(i))
            .map(|c| c.name.clone());
        if self.running {
            return;
        }
        self.running = true;
        self.outcome = None;
        cx.notify();
        let (driver, database, table, paths) = (
            self.driver.clone(),
            self.database.clone(),
            self.table.clone(),
            self.paths.clone(),
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                let binary = arumu_core::search::is_binary(&content.column_type);
                let files = file_rows(&paths, binary)?;
                let mut columns = vec![content.name.clone()];
                columns.extend(name.clone());
                let rows: Vec<Vec<Value>> = files
                    .into_iter()
                    .map(|(file, value)| {
                        let mut row = vec![value];
                        if name.is_some() {
                            row.push(Value::text(file));
                        }
                        row
                    })
                    .collect();
                driver.insert_rows(&database, &table, &columns, &rows).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.running = false;
                this.outcome = Some(result.map_err(|e| e.to_string().into()));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for InsertFiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let outcome = self.outcome.as_ref().map(|outcome| match outcome {
            Ok(rows) => div()
                .text_sm()
                .child(SharedString::from(format!("{} {rows}", tr("files.done")))),
            Err(error) => div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(error.clone()),
        });
        v_flex()
            .gap_3()
            .child(div().text_sm().child(SharedString::from(format!(
                "{} {}",
                self.paths.len(),
                tr("files.chosen")
            ))))
            .child(field("files.content", Select::new(&self.content)))
            .child(field("files.name", Select::new(&self.name)))
            .children(outcome)
            .child(
                h_flex().justify_end().child(
                    Button::new("insert-files")
                        .primary()
                        .label(tr("files.insert"))
                        .disabled(self.running)
                        .on_click(cx.listener(|this, _, window, cx| this.insert(window, cx))),
                ),
            )
    }
}
