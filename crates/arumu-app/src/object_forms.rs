//! Dialogs that create or change something on the server: a database, a table.

use arumu_core::{Collation, Connection, Result};
use gpui::{
    Context, EventEmitter, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Window,
};
use gpui_component::input::{Input, InputState};
use gpui_component::select::Select;
use gpui_component::v_flex;

use crate::structure_forms::{Choice, choice, field, input, save_button, selected};

/// The statements a form wants run, or why it cannot say them.
pub struct Run(pub Result<Vec<String>>);

/// A new database: its name and, where the engine has them, a collation.
pub struct DatabaseForm {
    driver: Connection,
    name: gpui::Entity<InputState>,
    collations: Vec<Collation>,
    collation: Choice,
}

impl EventEmitter<Run> for DatabaseForm {}

impl DatabaseForm {
    pub fn new(
        driver: Connection,
        collations: Vec<Collation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The first choice leaves the server's default.
        let mut labels = vec![SharedString::from("—")];
        labels.extend(
            collations
                .iter()
                .map(|c| SharedString::from(format!("{} ({})", c.name, c.charset))),
        );
        DatabaseForm {
            driver,
            name: input("", window, cx),
            collation: choice(labels, 0, window, cx),
            collations,
        }
    }

    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        let picked = selected(&self.collation, cx)
            .checked_sub(1)
            .and_then(|i| self.collations.get(i));
        let built = self.driver.create_database_sql(
            &name,
            picked.map(|c| c.charset.as_str()),
            picked.map(|c| c.name.as_str()),
        );
        cx.emit(Run(built.map(|sql| vec![sql])));
    }

    #[cfg(test)]
    pub(crate) fn set_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name
            .update(cx, |input, cx| input.set_value(name.to_owned(), window, cx));
    }
}

impl Render for DatabaseForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let collation = (!self.collations.is_empty())
            .then(|| field("db.collation", Select::new(&self.collation)));
        v_flex()
            .gap_3()
            .child(field("schema.name", Input::new(&self.name)))
            .children(collation)
            .child(save_button(cx, Self::submit))
    }
}
