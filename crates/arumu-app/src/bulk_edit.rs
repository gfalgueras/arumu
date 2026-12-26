//! Changing the engine, collation or comment of several tables at once.

use arumu_core::Connection;
use arumu_core::bulk::{Bulk, option_statements};
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::select::Select;
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};

use crate::structure_forms::{Choice, choice, field, selected};
use crate::{backend, tr};

pub struct BulkEdit {
    driver: Connection,
    database: String,
    tables: Vec<(String, bool)>,
    /// The first choice of each leaves what the tables have.
    engines: Option<(Choice, Vec<String>)>,
    collations: Option<(Choice, Vec<String>)>,
    set_comment: bool,
    comment: Entity<InputState>,
    pub(crate) running: bool,
    /// How many statements ran, or what went wrong.
    pub(crate) outcome: Option<std::result::Result<usize, SharedString>>,
}

impl BulkEdit {
    pub fn new(
        driver: Connection,
        database: String,
        tables: Vec<String>,
        engines: Vec<String>,
        collations: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let list = |items: Vec<String>, window: &mut Window, cx: &mut Context<Self>| {
            (!items.is_empty()).then(|| {
                let mut options = vec![SharedString::from("—")];
                options.extend(items.iter().cloned().map(SharedString::from));
                (choice(options, 0, window, cx), items)
            })
        };
        BulkEdit {
            engines: list(engines, window, cx),
            collations: list(collations, window, cx),
            comment: cx.new(|cx| InputState::new(window, cx)),
            driver,
            database,
            tables: tables.into_iter().map(|t| (t, true)).collect(),
            set_comment: false,
            running: false,
            outcome: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn only(&mut self, names: &[&str]) {
        for (name, on) in &mut self.tables {
            *on = names.contains(&name.as_str());
        }
    }

    #[cfg(test)]
    pub(crate) fn comment_all(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_comment = true;
        self.comment
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// What the choices ask for: the option picked, unless it is the first.
    fn picked(choice: &Option<(Choice, Vec<String>)>, cx: &Context<Self>) -> Option<String> {
        let (choice, items) = choice.as_ref()?;
        items.get(selected(choice, cx).checked_sub(1)?).cloned()
    }

    pub(crate) fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tables: Vec<String> = self
            .tables
            .iter()
            .filter(|(_, on)| *on)
            .map(|(name, _)| name.clone())
            .collect();
        if self.running || tables.is_empty() {
            return;
        }
        let bulk = Bulk {
            engine: Self::picked(&self.engines, cx),
            collation: Self::picked(&self.collations, cx),
            comment: self
                .set_comment
                .then(|| self.comment.read(cx).value().to_string()),
        };
        self.running = true;
        self.outcome = None;
        cx.notify();
        let (driver, database) = (self.driver.clone(), self.database.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                let statements = option_statements(&driver, &database, &tables, &bulk).await?;
                for run in driver
                    .execute(Some(&database), &statements, &Default::default())
                    .await?
                {
                    run.outcome?;
                }
                Ok(statements.len())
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

impl Render for BulkEdit {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tables = self.tables.iter().enumerate().map(|(index, (name, on))| {
            Checkbox::new(("bulk-table", index))
                .label(SharedString::from(name.clone()))
                .checked(*on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    this.tables[index].1 = *checked;
                    cx.notify();
                }))
        });
        let outcome = self.outcome.as_ref().map(|outcome| match outcome {
            Ok(count) => div()
                .text_sm()
                .child(SharedString::from(format!("{} {count}", tr("bulk.done")))),
            Err(error) => div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(error.clone()),
        });
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .id("bulk-tables")
                    .gap_1()
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .children(tables),
            )
            .children(
                self.engines
                    .as_ref()
                    .map(|(engines, _)| field("schema.option_engine", Select::new(engines))),
            )
            .children(
                self.collations
                    .as_ref()
                    .map(|(collations, _)| field("schema.collation", Select::new(collations))),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Checkbox::new("bulk-set-comment")
                            .label(tr("bulk.set_comment"))
                            .checked(self.set_comment)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_comment = *checked;
                                cx.notify();
                            })),
                    )
                    .child(Input::new(&self.comment).disabled(!self.set_comment)),
            )
            .children(outcome)
            .child(
                h_flex().justify_end().child(
                    Button::new("bulk-apply")
                        .primary()
                        .label(tr("bulk.apply"))
                        .disabled(self.running)
                        .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                ),
            )
    }
}
