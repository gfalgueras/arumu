//! What is different in the structure of two tables.

use arumu_core::Connection;
use arumu_core::compare::{Difference, compare, read};
use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::select::Select;
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};

use crate::structure_forms::{Choice, choice, field, selected};
use crate::{backend, tr};

pub struct CompareTables {
    driver: Connection,
    database: String,
    table: String,
    /// The tables it can be compared with: database and name.
    others: Vec<(String, String)>,
    target: Choice,
    running: bool,
    pub(crate) result: Option<std::result::Result<Vec<Difference>, SharedString>>,
}

impl CompareTables {
    pub fn new(
        driver: Connection,
        database: String,
        table: String,
        others: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let labels = others
            .iter()
            .map(|(db, name)| SharedString::from(format!("{db} · {name}")))
            .collect();
        CompareTables {
            target: choice(labels, 0, window, cx),
            driver,
            database,
            table,
            others,
            running: false,
            result: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn pick(&mut self, table: &str, window: &mut Window, cx: &mut Context<Self>) {
        let index = self
            .others
            .iter()
            .position(|(_, name)| name == table)
            .expect("the table can be compared");
        self.target.update(cx, |select, cx| {
            select.set_selected_index(Some(gpui_component::IndexPath::new(index)), window, cx)
        });
    }

    pub(crate) fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((other_db, other)) = self.others.get(selected(&self.target, cx)).cloned() else {
            return;
        };
        if self.running {
            return;
        }
        self.running = true;
        self.result = None;
        cx.notify();
        let (driver, database, table) = (
            self.driver.clone(),
            self.database.clone(),
            self.table.clone(),
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                let first = read(&driver, &database, &table).await?;
                let second = read(&driver, &other_db, &other).await?;
                Ok(compare(&first, &second))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.running = false;
                this.result = Some(result.map_err(|e| e.to_string().into()));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for CompareTables {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;
        let result = self.result.as_ref().map(|result| match result {
            Err(error) => div().text_color(cx.theme().danger).child(error.clone()),
            Ok(differences) if differences.is_empty() => div().text_sm().child(tr("compare.same")),
            Ok(differences) => {
                let lines =
                    differences.iter().map(|d| {
                        let side = |text: &Option<String>| {
                            text.clone()
                                .unwrap_or_else(|| tr("compare.missing").to_string())
                        };
                        v_flex()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(SharedString::from(format!("{} {}", d.kind, d.name))),
                            )
                            .child(div().font_family(mono.clone()).text_xs().child(
                                SharedString::from(format!(
                                    "{}   |   {}",
                                    side(&d.first),
                                    side(&d.second)
                                )),
                            ))
                    });
                div().child(
                    v_flex()
                        .id("compare-differences")
                        .gap_2()
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .p_2()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .children(lines),
                )
            }
        });
        v_flex()
            .gap_3()
            .child(field("compare.with", Select::new(&self.target)))
            .children(result)
            .child(
                h_flex().justify_end().child(
                    Button::new("compare-run")
                        .primary()
                        .label(tr("compare.run"))
                        .disabled(self.running)
                        .on_click(cx.listener(|this, _, window, cx| this.run(window, cx))),
                ),
            )
    }
}
