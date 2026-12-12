//! A table's columns, indexes, foreign keys and definition.
//!
//! Every change is turned into SQL, shown, and run only once confirmed.

use arumu_core::{
    CancelHandle, ColumnInfo, Connection, ForeignKey, IndexInfo, IndexKind, Result, SchemaChange,
};
use gpui::{
    AppContext as _, ClipboardItem, Context, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};

use crate::structure_forms::{ColumnForm, ForeignKeyForm, IndexForm, Submitted};
use crate::ui::{choices, confirm, notify_error};
use crate::{backend, tr};

/// The structure of the table in view was changed.
pub struct Changed;

struct Source {
    driver: Connection,
    database: String,
    table: String,
    /// The other tables of the database, for foreign keys.
    tables: Vec<SharedString>,
}

#[derive(Default)]
pub(crate) struct Structure {
    pub(crate) columns: Vec<ColumnInfo>,
    pub(crate) indexes: Vec<IndexInfo>,
    pub(crate) foreign_keys: Vec<ForeignKey>,
    create: String,
}

pub struct StructureView {
    source: Option<Source>,
    pub(crate) structure: Structure,
    section: usize,
    pub(crate) loading: bool,
    error: Option<SharedString>,
    generation: u64,
    form_subscription: Option<Subscription>,
}

impl EventEmitter<Changed> for StructureView {}

async fn read(driver: &Connection, database: &str, table: &str) -> Result<Structure> {
    Ok(Structure {
        columns: driver.columns(database, table).await?,
        indexes: driver.indexes(database, table).await?,
        foreign_keys: driver.foreign_keys(database, table).await?,
        create: driver.create_statement(database, table).await?,
    })
}

fn index_kind(kind: IndexKind) -> &'static str {
    match kind {
        IndexKind::Primary => "PRIMARY",
        IndexKind::Unique => "UNIQUE",
        IndexKind::Index => "INDEX",
        IndexKind::Fulltext => "FULLTEXT",
        IndexKind::Spatial => "SPATIAL",
    }
}

impl StructureView {
    pub fn new() -> Self {
        StructureView {
            source: None,
            structure: Structure::default(),
            section: 0,
            loading: false,
            error: None,
            generation: 0,
            form_subscription: None,
        }
    }

    pub fn show(
        &mut self,
        driver: Connection,
        database: String,
        table: String,
        tables: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = self
            .source
            .as_ref()
            .is_some_and(|s| s.database == database && s.table == table);
        if !same {
            self.structure = Structure::default();
        }
        self.source = Some(Source {
            driver,
            database,
            table,
            tables,
        });
        self.load(window, cx);
    }

    /// Forgets the table if it belongs to `driver`.
    pub fn close(&mut self, driver: &Connection, cx: &mut Context<Self>) {
        if self
            .source
            .as_ref()
            .is_some_and(|s| std::sync::Arc::ptr_eq(&s.driver, driver))
        {
            self.source = None;
            self.structure = Structure::default();
            self.generation += 1;
            cx.notify();
        }
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = &self.source else { return };
        let (driver, database, table) = (
            source.driver.clone(),
            source.database.clone(),
            source.table.clone(),
        );
        self.generation += 1;
        let generation = self.generation;
        self.loading = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let response =
                backend::run(async move { read(&driver, &database, &table).await }).await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match response {
                    Ok(structure) => this.structure = structure,
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows the SQL for `change` and runs it once confirmed.
    pub(crate) fn request(
        &mut self,
        change: &SchemaChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let statements =
            match source
                .driver
                .schema_change_sql(&source.database, &source.table, change)
            {
                Ok(statements) => statements,
                Err(error) => return notify_error(window, cx, error),
            };
        let preview: SharedString = format!("{};", statements.join(";\n")).into();
        let view = cx.weak_entity();
        confirm(
            window,
            cx,
            tr("edit.confirm"),
            Some(preview),
            tr("edit.run"),
            move |window, cx| {
                let statements = statements.clone();
                let _ = view.update(cx, |this, cx| this.apply(statements, window, cx));
            },
        );
    }

    pub(crate) fn apply(
        &mut self,
        statements: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let (driver, database) = (source.driver.clone(), source.database.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                let runs = driver
                    .execute(Some(&database), &statements, &CancelHandle::default())
                    .await?;
                match runs.into_iter().find_map(|run| run.outcome.err()) {
                    Some(error) => Err(error),
                    None => Ok(()),
                }
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    window.close_all_dialogs(cx);
                    cx.emit(Changed);
                    this.load(window, cx);
                }
                // An open form stays, so that it can be corrected.
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    fn submitted(&mut self, change: &Submitted, window: &mut Window, cx: &mut Context<Self>) {
        self.request(&change.0, window, cx);
    }

    fn edit_column(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let columns = self.structure.columns.clone();
        let form = cx.new(|cx| ColumnForm::new(&columns, index, window, cx));
        self.form_subscription = Some(cx.subscribe_in(
            &form,
            window,
            |this, _, change: &Submitted, window, cx| this.submitted(change, window, cx),
        ));
        let title = tr(if index.is_some() {
            "schema.edit_column"
        } else {
            "schema.add_column"
        });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(640.)).child(form.clone())
        });
    }

    fn add_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let columns = self
            .structure
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect();
        let form = cx.new(|cx| IndexForm::new(columns, window, cx));
        self.form_subscription = Some(cx.subscribe_in(
            &form,
            window,
            |this, _, change: &Submitted, window, cx| this.submitted(change, window, cx),
        ));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("schema.add_index"))
                .w(px(560.))
                .child(form.clone())
        });
    }

    fn add_foreign_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = &self.source else { return };
        let columns = self
            .structure
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect();
        let tables = source.tables.clone();
        let form = cx.new(|cx| ForeignKeyForm::new(columns, tables, window, cx));
        self.form_subscription = Some(cx.subscribe_in(
            &form,
            window,
            |this, _, change: &Submitted, window, cx| this.submitted(change, window, cx),
        ));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("schema.add_foreign_key"))
                .w(px(560.))
                .child(form.clone())
        });
    }

    /// Runs `ANALYZE`, `CHECK`… and shows what the server answered.
    fn maintain(&mut self, operation: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = &self.source else { return };
        let (driver, database, table) = (
            source.driver.clone(),
            source.database.clone(),
            source.table.clone(),
        );
        cx.spawn_in(window, async move |this, cx| {
            let result =
                backend::run(async move { driver.maintain(&database, &table, operation).await })
                    .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(lines) => {
                    let message = format!("{operation}\n{}", lines.join("\n"));
                    window.push_notification(Notification::info(message), cx);
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    fn row(cells: Vec<(f32, SharedString)>, cx: &Context<Self>) -> gpui::Div {
        let mut row = h_flex()
            .w_full()
            .min_h(px(30.))
            .px_2()
            .gap_2()
            .text_sm()
            .border_b_1()
            .border_color(cx.theme().border);
        for (width, text) in cells {
            let cell = div().truncate().child(text);
            // A width of zero takes what is left.
            row = row.child(if width == 0. {
                cell.flex_1().min_w_0()
            } else {
                cell.w(px(width))
            });
        }
        row
    }

    fn remove_button(
        &self,
        id: (&'static str, usize),
        change: SchemaChange,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .ghost()
            .xsmall()
            .label("✕")
            .tooltip(tr("schema.drop"))
            .on_click(cx.listener(move |this, _, window, cx| this.request(&change, window, cx)))
    }

    fn render_columns(&self, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let header = [
            (180., "schema.name"),
            (180., "schema.type"),
            (60., "schema.nullable"),
            (180., "schema.default"),
            (180., "schema.extra"),
            (0., "schema.comment"),
            (60., "schema.actions"),
        ]
        .map(|(width, key)| (width, tr(key)));
        let mut rows = vec![Self::row(header.to_vec(), cx).text_color(cx.theme().muted_foreground)];
        for (index, column) in self.structure.columns.iter().enumerate() {
            let name = if column.primary_key {
                format!("🔑 {}", column.name)
            } else {
                column.name.clone()
            };
            let extra = match &column.generated {
                Some((expression, _)) => format!("{} = {expression}", column.extra),
                None => column.extra.clone(),
            };
            let cells = vec![
                (180., name.into()),
                (180., column.column_type.clone().into()),
                (60., if column.nullable { "✓" } else { "" }.into()),
                (180., column.default.clone().unwrap_or_default().into()),
                (180., extra.into()),
                (0., column.comment.clone().into()),
            ];
            let drop = SchemaChange::DropColumn(column.name.clone());
            rows.push(
                Self::row(cells, cx).child(
                    h_flex()
                        .w(px(60.))
                        .child(
                            Button::new(("edit-column", index))
                                .ghost()
                                .xsmall()
                                .label("✎")
                                .tooltip(tr("conn.edit"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit_column(Some(index), window, cx)
                                })),
                        )
                        .child(self.remove_button(("drop-column", index), drop, cx)),
                ),
            );
        }
        rows
    }

    fn render_indexes(&self, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let mut rows = Vec::new();
        for (index, item) in self.structure.indexes.iter().enumerate() {
            let cells = vec![
                (220., item.name.clone().into()),
                (100., index_kind(item.kind).into()),
                (0., item.columns.join(", ").into()),
            ];
            let drop = SchemaChange::DropIndex(item.clone());
            rows.push(Self::row(cells, cx).child(self.remove_button(
                ("drop-index", index),
                drop,
                cx,
            )));
        }
        rows
    }

    fn render_foreign_keys(&self, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let mut rows = Vec::new();
        for (index, key) in self.structure.foreign_keys.iter().enumerate() {
            let target = format!(
                "{} → {} ({})",
                key.columns.join(", "),
                key.referenced_table,
                key.referenced_columns.join(", ")
            );
            let rules = format!("ON UPDATE {} · ON DELETE {}", key.on_update, key.on_delete);
            let cells = vec![
                (220., key.name.clone().into()),
                (0., target.into()),
                (320., rules.into()),
            ];
            let drop = SchemaChange::DropForeignKey(key.name.clone());
            rows.push(Self::row(cells, cx).child(self.remove_button(
                ("drop-key", index),
                drop,
                cx,
            )));
        }
        rows
    }

    fn render_definition(&self, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let copy = Button::new("copy-definition")
            .small()
            .label(tr("schema.copy"))
            .on_click(cx.listener(|this, _, _, cx| {
                let statement = this.structure.create.clone();
                cx.write_to_clipboard(ClipboardItem::new_string(statement));
            }));
        let lines = self.structure.create.lines().map(|line| {
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_sm()
                .child(SharedString::from(line.to_owned()))
        });
        vec![
            h_flex().p_2().justify_end().child(copy),
            v_flex().px_2().children(lines),
        ]
    }
}

impl Render for StructureView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(source) = &self.source else {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child(tr("app.pick_table"));
        };
        let title: SharedString = format!("{}.{}", source.database, source.table).into();
        let operations = source.driver.maintenance_operations();
        let labels = [
            "schema.columns",
            "schema.indexes",
            "schema.foreign_keys",
            "schema.definition",
        ]
        .map(tr);
        let sections = choices("section", &labels, self.section, cx, |this, index, _, _| {
            this.section = index
        });

        let add = match self.section {
            0 => Some(
                Button::new("add-column")
                    .label(tr("schema.add_column"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.edit_column(None, window, cx)),
                    ),
            ),
            1 => Some(
                Button::new("add-index")
                    .label(tr("schema.add_index"))
                    .on_click(cx.listener(|this, _, window, cx| this.add_index(window, cx))),
            ),
            2 => Some(
                Button::new("add-key")
                    .label(tr("schema.add_foreign_key"))
                    .on_click(cx.listener(|this, _, window, cx| this.add_foreign_key(window, cx))),
            ),
            _ => None,
        };
        let maintenance: Vec<Button> =
            operations
                .iter()
                .enumerate()
                .map(|(index, &operation)| {
                    Button::new(("maintain", index))
                        .ghost()
                        .small()
                        .label(operation)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.maintain(operation, window, cx)
                        }))
                })
                .collect();
        let rows = match self.section {
            0 => self.render_columns(cx),
            1 => self.render_indexes(cx),
            2 => self.render_foreign_keys(cx),
            _ => self.render_definition(cx),
        };

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .child(div().child(title))
                    .child(sections)
                    .child(div().flex_1())
                    .children(maintenance)
                    .children(add)
                    .child(
                        Button::new("refresh-structure")
                            .label(tr("data.refresh"))
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                    ),
            )
            .children(self.loading.then(|| div().px_2().child(tr("app.loading"))))
            .children(
                self.error
                    .clone()
                    .map(|error| div().px_2().text_color(cx.theme().danger).child(error)),
            )
            .child(
                v_flex()
                    .id("structure-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}
