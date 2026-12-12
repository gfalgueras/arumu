//! A table's columns, indexes, foreign keys and definition.
//!
//! Every change is turned into SQL, shown, and run only once confirmed.

use arumu_core::sql::Syntax;
use arumu_core::{
    CancelHandle, ColumnInfo, Connection, ForeignKey, IndexInfo, IndexKind, Position, Result,
    SchemaChange,
};
use gpui::{
    AppContext as _, ClipboardItem, Context, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};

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

#[derive(Clone, Default)]
pub(crate) struct Structure {
    pub(crate) columns: Vec<ColumnInfo>,
    pub(crate) indexes: Vec<IndexInfo>,
    pub(crate) foreign_keys: Vec<ForeignKey>,
    create: String,
}

/// A change prepared but not run yet.
struct Pending {
    change: SchemaChange,
    statements: Vec<String>,
}

pub struct StructureView {
    source: Option<Source>,
    /// The table as the database has it.
    loaded: Structure,
    /// The table as it will be, which is what is shown and edited.
    pub(crate) structure: Structure,
    pending: Vec<Pending>,
    applying: bool,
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
            loaded: Structure::default(),
            structure: Structure::default(),
            pending: Vec::new(),
            applying: false,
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
            self.reset();
        }
        self.source = Some(Source {
            driver,
            database,
            table,
            tables,
        });
        // Looking elsewhere and back keeps what was prepared.
        if self.pending.is_empty() {
            self.load(window, cx);
        }
    }

    /// Forgets the table if it belongs to `driver`.
    pub fn close(&mut self, driver: &Connection, cx: &mut Context<Self>) {
        if self
            .source
            .as_ref()
            .is_some_and(|s| std::sync::Arc::ptr_eq(&s.driver, driver))
        {
            self.source = None;
            self.reset();
            self.generation += 1;
            cx.notify();
        }
    }

    fn reset(&mut self) {
        self.loaded = Structure::default();
        self.structure = Structure::default();
        self.pending.clear();
    }

    /// Shows the loaded table with the pending changes made to it.
    fn replay(&mut self, cx: &mut Context<Self>) {
        let mut structure = self.loaded.clone();
        for pending in &self.pending {
            pending.change.preview(
                &mut structure.columns,
                &mut structure.indexes,
                &mut structure.foreign_keys,
            );
        }
        self.structure = structure;
        cx.notify();
    }

    pub(crate) fn undo(&mut self, cx: &mut Context<Self>) {
        self.pending.pop();
        self.replay(cx);
    }

    fn discard(&mut self, cx: &mut Context<Self>) {
        self.pending.clear();
        self.replay(cx);
    }

    /// What applying would run.
    fn script(&self) -> String {
        let statements = self.pending.iter().flat_map(|p| &p.statements);
        statements.map(|s| format!("{s};\n")).collect()
    }

    #[cfg(test)]
    pub(crate) fn pending_count(&self) -> usize {
        self.pending.len()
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
                    Ok(structure) => {
                        this.loaded = structure;
                        this.replay(cx);
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds `changes` to what applying will run, or none if one is refused.
    pub(crate) fn request(
        &mut self,
        changes: &[SchemaChange],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let pending = changes.iter().map(|change| {
            let driver = &source.driver;
            driver
                .schema_change_sql(&source.database, &source.table, change)
                .map(|statements| Pending {
                    change: change.clone(),
                    statements,
                })
        });
        match pending.collect::<Result<Vec<_>>>() {
            Ok(pending) => self.pending.extend(pending),
            Err(error) => return notify_error(window, cx, error),
        }
        window.close_all_dialogs(cx);
        self.replay(cx);
    }

    /// Shows the script and runs it once confirmed.
    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let preview: SharedString = self.script().into();
        let view = cx.weak_entity();
        confirm(
            window,
            cx,
            tr("edit.confirm"),
            Some(preview),
            tr("edit.run"),
            move |window, cx| {
                let _ = view.update(cx, |this, cx| this.apply(window, cx));
            },
        );
    }

    /// Runs the pending changes. PostgreSQL and SQLite take all of them or none;
    /// MySQL commits each statement, so those that ran stop being pending.
    pub(crate) fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = &self.source else { return };
        if self.applying || self.pending.is_empty() {
            return;
        }
        let (driver, database) = (source.driver.clone(), source.database.clone());
        let atomic = driver.syntax() != Syntax::MySql;
        let mut statements: Vec<String> = self
            .pending
            .iter()
            .flat_map(|p| p.statements.clone())
            .collect();
        if atomic {
            statements.insert(0, "BEGIN".into());
            statements.push("COMMIT".into());
        }
        self.applying = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                let runs = driver
                    .execute(Some(&database), &statements, &CancelHandle::default())
                    .await?;
                let ran = runs.iter().take_while(|run| run.outcome.is_ok()).count();
                Ok((ran, runs.into_iter().find_map(|run| run.outcome.err())))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.applying = false;
                let (mut ran, error) = match result {
                    Ok((ran, error)) => (ran, error),
                    Err(error) => (0, Some(error)),
                };
                if atomic && error.is_some() {
                    ran = 0;
                }
                // Forget the changes that ran in full.
                let done = if error.is_none() {
                    this.pending.len()
                } else {
                    let fit = |p: &Pending| {
                        let fits = ran >= p.statements.len();
                        ran = ran.saturating_sub(p.statements.len());
                        fits
                    };
                    this.pending
                        .iter()
                        .map(fit)
                        .take_while(|&fits| fits)
                        .count()
                };
                this.pending.drain(..done);
                if done > 0 {
                    cx.emit(Changed);
                }
                if let Some(error) = error {
                    notify_error(window, cx, error);
                }
                this.load(window, cx);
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

    fn edit_index(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let columns = self
            .structure
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect();
        let original = index.and_then(|i| self.structure.indexes.get(i)).cloned();
        let title = tr(if original.is_some() {
            "schema.edit_index"
        } else {
            "schema.add_index"
        });
        let form = cx.new(|cx| IndexForm::new(columns, original, window, cx));
        self.form_subscription = Some(cx.subscribe_in(
            &form,
            window,
            |this, _, change: &Submitted, window, cx| this.submitted(change, window, cx),
        ));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(560.)).child(form.clone())
        });
    }

    fn edit_foreign_key(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let columns = self
            .structure
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect();
        let tables = source.tables.clone();
        let original = index
            .and_then(|i| self.structure.foreign_keys.get(i))
            .cloned();
        let title = tr(if original.is_some() {
            "schema.edit_foreign_key"
        } else {
            "schema.add_foreign_key"
        });
        let form = cx.new(|cx| ForeignKeyForm::new(columns, tables, original, window, cx));
        self.form_subscription = Some(cx.subscribe_in(
            &form,
            window,
            |this, _, change: &Submitted, window, cx| this.submitted(change, window, cx),
        ));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(560.)).child(form.clone())
        });
    }

    /// Swaps a column with its neighbour. Only MySQL can.
    pub(crate) fn move_column(
        &mut self,
        index: usize,
        up: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let columns = &self.structure.columns;
        let position = match (up, index) {
            (true, 0) => return,
            (true, 1) => Position::First,
            (true, _) => Position::After(columns[index - 2].name.clone()),
            (false, _) => match columns.get(index + 1) {
                Some(next) => Position::After(next.name.clone()),
                None => return,
            },
        };
        let Some(column) = columns.get(index).cloned() else {
            return;
        };
        let change = SchemaChange::ModifyColumn {
            old: column.clone(),
            column,
            position,
        };
        self.request(&[change], window, cx);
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
            .on_click(cx.listener(move |this, _, window, cx| {
                this.request(std::slice::from_ref(&change), window, cx)
            }))
    }

    fn render_columns(&self, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let header = [
            (180., "schema.name"),
            (180., "schema.type"),
            (60., "schema.nullable"),
            (180., "schema.default"),
            (180., "schema.extra"),
            (0., "schema.comment"),
            (120., "schema.actions"),
        ]
        .map(|(width, key)| (width, tr(key)));
        let mut rows = vec![Self::row(header.to_vec(), cx).text_color(cx.theme().muted_foreground)];
        let movable = self
            .source
            .as_ref()
            .is_some_and(|s| s.driver.syntax() == Syntax::MySql);
        let last = self.structure.columns.len().saturating_sub(1);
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
                        .w(px(120.))
                        .children(
                            movable
                                .then(|| {
                                    [("▲", true, index == 0), ("▼", false, index == last)].map(
                                        |(label, up, at_end)| {
                                            Button::new((if up { "up" } else { "down" }, index))
                                                .ghost()
                                                .xsmall()
                                                .label(label)
                                                .disabled(at_end)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.move_column(index, up, window, cx)
                                                    },
                                                ))
                                        },
                                    )
                                })
                                .into_iter()
                                .flatten(),
                        )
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
            let edit =
                Button::new(("edit-index", index))
                    .ghost()
                    .xsmall()
                    .label("✎")
                    .tooltip(tr("conn.edit"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_index(Some(index), window, cx)
                    }));
            let remove = self.remove_button(("drop-index", index), drop, cx);
            rows.push(Self::row(cells, cx).child(edit).child(remove));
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
            let edit = Button::new(("edit-key", index))
                .ghost()
                .xsmall()
                .label("✎")
                .tooltip(tr("conn.edit"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.edit_foreign_key(Some(index), window, cx)
                }));
            let remove = self.remove_button(("drop-key", index), drop, cx);
            rows.push(Self::row(cells, cx).child(edit).child(remove));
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

impl StructureView {
    fn render_pending(&self, cx: &mut Context<Self>) -> gpui::Div {
        let count = self.pending.len();
        h_flex()
            .px_2()
            .py_1()
            .gap_2()
            .bg(cx.theme().muted)
            .child(div().flex_1().text_sm().child(SharedString::from(
                rust_i18n::t!("schema.pending", count = count).to_string(),
            )))
            .child(
                Button::new("undo-change")
                    .small()
                    .ghost()
                    .label(tr("schema.undo"))
                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            )
            .child(
                Button::new("copy-alter")
                    .small()
                    .ghost()
                    .label(tr("schema.copy_alter"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(this.script()));
                    })),
            )
            .child(
                Button::new("discard-changes")
                    .small()
                    .label(tr("schema.discard"))
                    .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
            )
            .child(
                Button::new("apply-changes")
                    .small()
                    .primary()
                    .label(tr("schema.apply"))
                    .disabled(self.applying)
                    .on_click(cx.listener(|this, _, window, cx| this.commit(window, cx))),
            )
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
                    .on_click(cx.listener(|this, _, window, cx| this.edit_index(None, window, cx))),
            ),
            2 => Some(
                Button::new("add-key")
                    .label(tr("schema.add_foreign_key"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.edit_foreign_key(None, window, cx)),
                    ),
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
            .children((!self.pending.is_empty()).then(|| self.render_pending(cx)))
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
