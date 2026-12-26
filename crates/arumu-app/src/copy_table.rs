//! Copying a table, with or without its rows, to another database or server.

use arumu_core::Connection;
use arumu_core::transfer::copy_table_to;
use gpui::{
    Context, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::select::Select;
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};

use crate::structure_forms::{Choice, choice, field, selected};
use crate::{backend, tr};

/// A database a table can go to.
pub struct Destination {
    pub connection: String,
    pub driver: Connection,
    pub database: String,
}

pub struct CopyTable {
    driver: Connection,
    database: String,
    table: String,
    destinations: Vec<Destination>,
    target: Choice,
    with_data: bool,
    pub(crate) running: bool,
    /// How it ended: the rows copied, or the error.
    pub(crate) outcome: Option<std::result::Result<u64, SharedString>>,
}

impl CopyTable {
    pub fn new(
        driver: Connection,
        database: String,
        table: String,
        destinations: Vec<Destination>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let labels = destinations
            .iter()
            .map(|d| SharedString::from(format!("{} · {}", d.connection, d.database)))
            .collect();
        CopyTable {
            driver,
            database,
            table,
            target: choice(labels, 0, window, cx),
            destinations,
            with_data: true,
            running: false,
            outcome: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn pick(&mut self, database: &str, window: &mut Window, cx: &mut Context<Self>) {
        let index = self
            .destinations
            .iter()
            .position(|d| d.database == database)
            .expect("the database is a destination");
        self.target.update(cx, |select, cx| {
            select.set_selected_index(Some(gpui_component::IndexPath::new(index)), window, cx)
        });
    }

    pub(crate) fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(destination) = self.destinations.get(selected(&self.target, cx)) else {
            return;
        };
        if self.running {
            return;
        }
        self.running = true;
        self.outcome = None;
        cx.notify();
        let (source, database, table) = (
            self.driver.clone(),
            self.database.clone(),
            self.table.clone(),
        );
        let (target, target_database) = (destination.driver.clone(), destination.database.clone());
        let with_data = self.with_data;
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                copy_table_to(
                    &source,
                    &database,
                    &table,
                    &target,
                    &target_database,
                    with_data,
                )
                .await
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

impl Render for CopyTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let outcome = self.outcome.as_ref().map(|outcome| match outcome {
            Ok(rows) => {
                div()
                    .text_sm()
                    .child(SharedString::from(format!("{} {}", tr("copy.done"), rows)))
            }
            Err(error) => div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(error.clone()),
        });
        v_flex()
            .gap_3()
            .child(field("copy.target", Select::new(&self.target)))
            .child(
                Checkbox::new("copy-data")
                    .label(tr("tree.copy_data"))
                    .checked(self.with_data)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.with_data = *checked;
                        cx.notify();
                    })),
            )
            .children(outcome)
            .child(
                h_flex().justify_end().child(
                    Button::new("copy-table")
                        .primary()
                        .label(tr("copy.copy"))
                        .disabled(self.running)
                        .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
                ),
            )
    }
}
