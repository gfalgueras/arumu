//! A table's columns, indexes, foreign keys and definition.
//!
//! Every change is turned into SQL, shown, and run only once confirmed.

use arumu_core::sql::Syntax;
use arumu_core::{
    CancelHandle, CheckConstraint, ColumnInfo, Connection, Definition, ForeignKey, IndexInfo,
    IndexKind, PartitionInfo, Position, Result, SchemaChange, TableOptions, TableState,
};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, ParentElement as _, SharedString, Subscription,
    Window, px,
};
use gpui_component::WindowExt as _;
use gpui_component::resizable::ResizableState;

use crate::structure_forms::{
    CheckForm, ColumnForm, ForeignKeyForm, IndexForm, Submitted, TableOptionsForm,
};
use crate::ui::{confirm, notify_error};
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
    pub(crate) checks: Vec<CheckConstraint>,
    /// Read only: they are changed with the SQL editor.
    pub(crate) partitions: Vec<PartitionInfo>,
    /// What the engine lets be set on the table as a whole, if anything.
    pub(crate) options: Option<TableOptions>,
    create: String,
    /// What an engine that rebuilds tables needs to know to do it.
    definition: Definition,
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
    /// The tab under the columns: indexes, foreign keys, maintenance.
    section: usize,
    /// The column picked in the table, which the arrows move.
    selected: Option<usize>,
    /// The divide between the columns and the tabs under them.
    split: Entity<ResizableState>,
    /// What the server answered to the last maintenance operation.
    maintenance: Option<(String, Vec<String>)>,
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
        checks: driver.checks(database, table).await?,
        partitions: driver.partitions(database, table).await?,
        options: driver.table_options(database, table).await?,
        create: driver.create_statement(database, table).await?,
        definition: driver.definition(database, table).await?,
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
    pub fn new(cx: &mut Context<Self>) -> Self {
        StructureView {
            split: cx.new(|_| ResizableState::default()),
            source: None,
            loaded: Structure::default(),
            structure: Structure::default(),
            pending: Vec::new(),
            applying: false,
            section: 0,
            selected: None,
            maintenance: None,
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
        self.selected = None;
        self.maintenance = None;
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
            pending.change.preview_checks(&mut structure.checks);
        }
        for pending in &self.pending {
            if let SchemaChange::SetOptions { new, .. } = &pending.change {
                structure.options = Some(new.clone());
            }
        }
        self.structure = structure;
        let count = self.structure.columns.len();
        self.selected = self.selected.filter(|&at| at < count);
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
    pub(crate) fn selected(&self) -> Option<usize> {
        self.selected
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
        // Each change is made to the table as the ones before it leave it.
        let mut state = TableState {
            columns: self.structure.columns.clone(),
            indexes: self.structure.indexes.clone(),
            foreign_keys: self.structure.foreign_keys.clone(),
            definition: self.structure.definition.clone(),
        };
        let mut made = Vec::new();
        for change in changes {
            let statements = source.driver.schema_change_sql_for(
                &source.database,
                &source.table,
                change,
                &state,
            );
            match statements {
                Ok(statements) => made.push(Pending {
                    change: change.clone(),
                    statements,
                }),
                Err(error) => return notify_error(window, cx, error),
            }
            change.preview(
                &mut state.columns,
                &mut state.indexes,
                &mut state.foreign_keys,
            );
        }
        self.pending.extend(made);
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
            statements = driver.atomic_script(statements);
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

    /// Edits column `index`, or adds one after `after` when `index` is `None`.
    fn edit_column(
        &mut self,
        index: Option<usize>,
        after: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let (families, unsigned_ok) = (
            source.driver.column_types(),
            source.driver.supports_unsigned(),
        );
        let columns = self.structure.columns.clone();
        let form =
            cx.new(|cx| ColumnForm::new(&columns, index, after, families, unsigned_ok, window, cx));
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
        let capabilities = self.source.as_ref().map_or((&[][..], false), |s| {
            (s.driver.index_methods(), s.driver.supports_index_prefix())
        });
        let form = cx.new(|cx| IndexForm::new(columns, original, capabilities, window, cx));
        self.form_subscription = Some(cx.subscribe_in(
            &form,
            window,
            |this, _, change: &Submitted, window, cx| this.submitted(change, window, cx),
        ));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(560.)).child(form.clone())
        });
    }

    /// Reads what the options can be chosen from, and asks for them.
    fn edit_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(source), Some(options)) = (&self.source, self.structure.options.clone()) else {
            return;
        };
        let driver = source.driver.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (listing, other) = (driver.clone(), driver);
            // Without the lists the form still shows what the table has now.
            let engines = backend::run(async move { listing.engines().await })
                .await
                .unwrap_or_default();
            let collations = backend::run(async move { other.collations().await })
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|c| c.name)
                .collect();
            let _ = this.update_in(cx, |this, window, cx| {
                let form =
                    cx.new(|cx| TableOptionsForm::new(options, engines, collations, window, cx));
                this.form_subscription = Some(cx.subscribe_in(
                    &form,
                    window,
                    |this, _, change: &Submitted, window, cx| this.submitted(change, window, cx),
                ));
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog
                        .title(tr("schema.edit_options"))
                        .w(px(480.))
                        .child(form.clone())
                });
            });
        })
        .detach();
    }

    fn edit_check(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let original = index.and_then(|i| self.structure.checks.get(i)).cloned();
        let title = tr(if original.is_some() {
            "schema.edit_check"
        } else {
            "schema.add_check"
        });
        let form = cx.new(|cx| CheckForm::new(original, window, cx));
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
        // The arrows keep moving the same column.
        self.selected = Some(if up { index - 1 } else { index + 1 });
    }

    /// Runs `ANALYZE`, `CHECK`… and keeps what the server answered, for the maintenance tab.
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
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(lines) => this.maintenance = Some((operation.to_owned(), lines)),
                    Err(error) => notify_error(window, cx, error),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

mod layout;
