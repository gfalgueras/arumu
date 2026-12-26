//! Table maintenance for several tables at once: pick the tables, pick the operation, read what
//! the server answered for each.

use arumu_core::Connection;
use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::checkbox::Checkbox;
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};

use crate::{backend, tr};

/// What an operation answered for a table: its lines, or why it failed.
pub(crate) type Answer = (String, std::result::Result<Vec<String>, String>);

pub struct Maintenance {
    driver: Connection,
    database: String,
    tables: Vec<(String, bool)>,
    pub(crate) running: bool,
    /// The operation run last and what each table answered.
    pub(crate) answers: Option<(&'static str, Vec<Answer>)>,
}

impl Maintenance {
    pub fn new(driver: Connection, database: String, tables: Vec<String>) -> Self {
        Maintenance {
            driver,
            database,
            tables: tables.into_iter().map(|t| (t, true)).collect(),
            running: false,
            answers: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn only(&mut self, names: &[&str]) {
        for (name, on) in &mut self.tables {
            *on = names.contains(&name.as_str());
        }
    }

    /// Runs `operation` on each table ticked, one after the other.
    pub(crate) fn run(
        &mut self,
        operation: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tables: Vec<String> = self
            .tables
            .iter()
            .filter(|(_, on)| *on)
            .map(|(name, _)| name.clone())
            .collect();
        if self.running || tables.is_empty() {
            return;
        }
        self.running = true;
        self.answers = None;
        cx.notify();
        let (driver, database) = (self.driver.clone(), self.database.clone());
        cx.spawn_in(window, async move |this, cx| {
            let mut answers = Vec::new();
            for table in tables {
                let (driver, database, name) = (driver.clone(), database.clone(), table.clone());
                let answer =
                    backend::run(async move { driver.maintain(&database, &name, operation).await })
                        .await
                        .map_err(|e| e.to_string());
                answers.push((table, answer));
            }
            let _ = this.update(cx, |this, cx| {
                this.running = false;
                this.answers = Some((operation, answers));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Maintenance {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tables = self.tables.iter().enumerate().map(|(index, (name, on))| {
            Checkbox::new(("maintain-table", index))
                .label(SharedString::from(name.clone()))
                .checked(*on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    this.tables[index].1 = *checked;
                    cx.notify();
                }))
        });
        let operations: Vec<Button> = self
            .driver
            .maintenance_operations()
            .iter()
            .map(|&operation| {
                Button::new(operation)
                    .label(operation)
                    .disabled(self.running)
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.run(operation, window, cx)),
                    )
            })
            .collect();
        let mono = cx.theme().mono_font_family.clone();
        let answers = self.answers.as_ref().map(|(operation, answers)| {
            v_flex()
                .id("maintenance-answers")
                .gap_2()
                .max_h(px(220.))
                .overflow_y_scroll()
                .p_2()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted)
                .children(answers.iter().map(|(table, answer)| {
                    let (lines, color) = match answer {
                        Ok(lines) => (lines.join(" · "), cx.theme().foreground),
                        Err(error) => (error.clone(), cx.theme().danger),
                    };
                    v_flex()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(SharedString::from(format!("{operation} · {table}"))),
                        )
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(color)
                                .child(SharedString::from(lines)),
                        )
                }))
        });
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .id("maintenance-tables")
                    .gap_1()
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .children(tables),
            )
            .child(h_flex().gap_2().flex_wrap().children(operations))
            .children(
                self.running
                    .then(|| div().text_sm().child(tr("maintenance.running"))),
            )
            .children(answers)
    }
}
