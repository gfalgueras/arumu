//! Dialogs that create or change something on the server: a database, a table.

use arumu_core::{Collation, Connection, Result};
use gpui::{
    Context, EventEmitter, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Window,
};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::select::Select;
use gpui_component::v_flex;

use crate::structure_forms::{Choice, choice, field, input, save_button, selected};

/// The statements a form wants run, or why it cannot say them, and the name it was given.
pub struct Run(pub Result<Vec<String>>, pub String);

/// A new database: its name and, where the engine has them, a collation. Or an existing one,
/// whose collation is changed.
pub struct DatabaseForm {
    driver: Connection,
    /// The database being changed, if it is not a new one.
    existing: Option<String>,
    name: gpui::Entity<InputState>,
    collations: Vec<Collation>,
    collation: Choice,
}

impl EventEmitter<Run> for DatabaseForm {}

impl DatabaseForm {
    pub fn new(
        driver: Connection,
        existing: Option<(String, Option<String>)>,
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
        let current = existing
            .as_ref()
            .and_then(|(_, collation)| collation.as_deref())
            .and_then(|current| collations.iter().position(|c| c.name == current));
        DatabaseForm {
            driver,
            name: input(existing.as_ref().map_or("", |(name, _)| name), window, cx),
            collation: choice(labels, current.map_or(0, |i| i + 1), window, cx),
            existing: existing.map(|(name, _)| name),
            collations,
        }
    }

    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        let picked = selected(&self.collation, cx)
            .checked_sub(1)
            .and_then(|i| self.collations.get(i));
        let (charset, collation) = (
            picked.map(|c| c.charset.as_str()),
            picked.map(|c| c.name.as_str()),
        );
        let built = match &self.existing {
            Some(existing) => self.driver.alter_database_sql(existing, charset, collation),
            None => self.driver.create_database_sql(&name, charset, collation),
        };
        cx.emit(Run(built.map(|sql| vec![sql]), name));
    }

    #[cfg(test)]
    pub(crate) fn set_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name
            .update(cx, |input, cx| input.set_value(name.to_owned(), window, cx));
    }

    /// Picks a collation of the list by name, as a click on it would.
    #[cfg(test)]
    pub(crate) fn pick_collation(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self
            .collations
            .iter()
            .position(|c| c.name == name)
            .expect("a collation of the list");
        self.collation.update(cx, |state, cx| {
            state.set_selected_index(Some(gpui_component::IndexPath::new(at + 1)), window, cx)
        });
    }
}

impl Render for DatabaseForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let collation = (!self.collations.is_empty())
            .then(|| field("db.collation", Select::new(&self.collation)));
        v_flex()
            .gap_3()
            .children(match &self.existing {
                Some(name) => Some(field(
                    "schema.name",
                    gpui::div().child(SharedString::from(name.clone())),
                )),
                None => Some(field("schema.name", Input::new(&self.name))),
            })
            .children(collation)
            .child(save_button(cx, Self::submit))
    }
}

/// What a table's name form is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TableName {
    Create,
    Rename,
    Duplicate,
}

/// The new name of a table, for renaming it or for a copy of it (which can take the rows too).
pub struct TableNameForm {
    mode: TableName,
    driver: Connection,
    database: String,
    table: String,
    /// What the engine says creates the table, which SQLite needs to copy it.
    create_sql: String,
    name: gpui::Entity<InputState>,
    with_data: bool,
}

impl EventEmitter<Run> for TableNameForm {}

impl TableNameForm {
    pub fn new(
        mode: TableName,
        driver: Connection,
        database: String,
        table: String,
        create_sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let suggestion = match mode {
            TableName::Create => String::new(),
            TableName::Rename => table.clone(),
            TableName::Duplicate => format!("{table}_copy"),
        };
        TableNameForm {
            mode,
            driver,
            name: input(&suggestion, window, cx),
            database,
            table,
            create_sql,
            with_data: true,
        }
    }

    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        let built = match self.mode {
            TableName::Create => self
                .driver
                .create_table_sql(&self.database, &name)
                .map(|sql| vec![sql]),
            TableName::Rename => self
                .driver
                .rename_table_sql(&self.database, &self.table, &name)
                .map(|sql| vec![sql]),
            TableName::Duplicate => self.driver.copy_table_sql(
                &self.database,
                &self.table,
                &name,
                self.with_data,
                &self.create_sql,
            ),
        };
        cx.emit(Run(built, name));
    }

    #[cfg(test)]
    pub(crate) fn set_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name
            .update(cx, |input, cx| input.set_value(name.to_owned(), window, cx));
    }
}

impl Render for TableNameForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = (self.mode == TableName::Duplicate).then(|| {
            Checkbox::new("with-data")
                .label(crate::tr("tree.copy_data"))
                .checked(self.with_data)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    this.with_data = *checked;
                    cx.notify();
                }))
        });
        v_flex()
            .gap_3()
            .child(field("schema.name", Input::new(&self.name)))
            .children(data)
            .child(save_button(cx, Self::submit))
    }
}
