//! The paginated, sortable, editable contents of one table.

use std::sync::Arc;

use arumu_core::mysql::MySqlDriver;
use arumu_core::{CellValue, ColumnInfo, Driver as _, RowEdit, Sort, TableQuery, Value};
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Subscription, WeakEntity, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::notification::Notification;
use gpui_component::table::{DataTable, TableEvent, TableState};
use gpui_component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};

use crate::grid::Grid;
use crate::{backend, tr};

const PAGE_SIZE: u64 = 500;

struct Source {
    driver: Arc<MySqlDriver>,
    database: String,
    table: String,
    columns: Vec<ColumnInfo>,
}

pub struct DataView {
    source: Option<Source>,
    pub(crate) grid: Entity<TableState<Grid>>,
    pub(crate) filter: Entity<InputState>,
    /// The filter in effect, which the box only replaces on Enter.
    applied_filter: String,
    sort: Option<Sort>,
    page: u64,
    pub(crate) total: u64,
    pub(crate) loading: bool,
    error: Option<SharedString>,
    /// Bumped on every load so that a late response is dropped.
    generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl DataView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view: WeakEntity<Self> = cx.weak_entity();
        let delegate = Grid::sortable(move |sort, window, cx| {
            let _ = view.update(cx, |this, cx| {
                this.sort = sort;
                this.page = 0;
                this.load(window, cx);
            });
        });
        let grid = cx.new(|cx| TableState::new(delegate, window, cx).cell_selectable(true));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(tr("data.filter")));
        let subscriptions = vec![
            cx.subscribe_in(
                &filter,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.apply_filter(window, cx);
                    }
                },
            ),
            cx.subscribe_in(&grid, window, |this, _, event: &TableEvent, window, cx| {
                if let TableEvent::DoubleClickedCell(row, column) = *event {
                    this.edit_cell(row, column, window, cx);
                }
            }),
        ];
        DataView {
            source: None,
            grid,
            filter,
            applied_filter: String::new(),
            sort: None,
            page: 0,
            total: 0,
            loading: false,
            error: None,
            generation: 0,
            _subscriptions: subscriptions,
        }
    }

    pub fn show(
        &mut self,
        driver: Arc<MySqlDriver>,
        database: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.source = Some(Source {
            driver,
            database,
            table,
            columns: Vec::new(),
        });
        self.sort = None;
        self.page = 0;
        self.applied_filter.clear();
        self.filter.update(cx, |f, cx| f.set_value("", window, cx));
        self.clear(cx);
        self.load(window, cx);
    }

    /// Forgets the table if it belongs to `driver`.
    pub fn close(&mut self, driver: &Arc<MySqlDriver>, cx: &mut Context<Self>) {
        if self
            .source
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(&s.driver, driver))
        {
            self.source = None;
            self.generation += 1;
            self.clear(cx);
        }
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.total = 0;
        self.error = None;
        self.loading = false;
        self.grid.update(cx, |grid, cx| {
            grid.delegate_mut().set(Default::default(), None);
            grid.clear_selection(cx);
            grid.refresh(cx);
        });
        cx.notify();
    }

    pub(crate) fn apply_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.applied_filter = self.filter.read(cx).value().to_string();
        self.page = 0;
        self.load(window, cx);
    }

    pub(crate) fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = &self.source else { return };
        let driver = source.driver.clone();
        let query = TableQuery {
            database: source.database.clone(),
            table: source.table.clone(),
            limit: PAGE_SIZE,
            offset: self.page * PAGE_SIZE,
            sort: self.sort.iter().cloned().collect(),
            filter: self.applied_filter.clone(),
        };
        self.generation += 1;
        let generation = self.generation;
        self.loading = true;
        self.error = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let response = backend::run(async move {
                let columns = driver.columns(&query.database, &query.table).await?;
                Ok((columns, driver.table_data(&query).await?))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match response {
                    Ok((columns, page)) => {
                        this.total = page.total;
                        if let Some(source) = &mut this.source {
                            source.columns = columns;
                        }
                        let sort = this.sort.clone();
                        this.grid.update(cx, |grid, cx| {
                            grid.delegate_mut().set(page.data, sort.as_ref());
                            grid.clear_selection(cx);
                            grid.refresh(cx);
                        });
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The primary key of a loaded row, or `None` if the table has none.
    fn key_of(&self, row: usize, cx: &Context<Self>) -> Option<Vec<(String, Value)>> {
        let source = self.source.as_ref()?;
        let data = &self.grid.read(cx).delegate().data;
        let values = data.rows.get(row)?;
        let key: Option<Vec<_>> = source
            .columns
            .iter()
            .filter(|c| c.primary_key)
            .map(|c| {
                let index = data.columns.iter().position(|name| *name == c.name)?;
                Some((c.name.clone(), values.get(index)?.clone()))
            })
            .collect();
        key.filter(|k| !k.is_empty())
    }

    pub(crate) fn edit_cell(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.key_of(row, cx) else {
            window.push_notification(Notification::warning(tr("data.no_key")), cx);
            return;
        };
        let data = &self.grid.read(cx).delegate().data;
        let (Some(name), Some(value)) = (
            data.columns.get(column).cloned(),
            data.rows.get(row).and_then(|r| r.get(column)),
        ) else {
            return;
        };
        let current = match value {
            Value::Null => String::new(),
            Value::Text(text) => text.to_string(),
            Value::Binary(_) => {
                window.push_notification(Notification::warning(tr("data.binary")), cx);
                return;
            }
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let view = cx.weak_entity();
        let title: SharedString = name.clone().into();

        window.open_dialog(cx, move |dialog, _, _| {
            // Each button turns the input into an edit, then asks to confirm.
            let button = |id: &'static str, label: &str, make: fn(String) -> Option<CellValue>| {
                let (view, input, key, name) =
                    (view.clone(), input.clone(), key.clone(), name.clone());
                Button::new(id)
                    .label(tr(label))
                    .on_click(move |_, window, cx| {
                        let edit = match make(input.read(cx).value().to_string()) {
                            Some(value) => RowEdit::Update {
                                key: key.clone(),
                                column: name.clone(),
                                value,
                            },
                            None => RowEdit::Delete { key: key.clone() },
                        };
                        window.close_dialog(cx);
                        let _ = view.update(cx, |this, cx| this.confirm(edit, window, cx));
                    })
            };
            dialog.title(title.clone()).w(px(560.)).child(
                v_flex().gap_3().child(Input::new(&input)).child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(button("delete", "edit.delete_row", |_| None).danger())
                        .child(div().flex_1())
                        .child(button("null", "edit.set_null", |_| {
                            Some(CellValue::Value(Value::Null))
                        }))
                        .child(button("expr", "edit.save_expr", |s| {
                            Some(CellValue::Expr(s))
                        }))
                        .child(
                            button("value", "edit.save_value", |s| {
                                Some(CellValue::Value(Value::text(s)))
                            })
                            .primary(),
                        ),
                ),
            )
        });
    }

    pub(crate) fn confirm(&mut self, edit: RowEdit, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = &self.source else { return };
        let driver = source.driver.clone();
        let (database, table) = (source.database.clone(), source.table.clone());
        let preview: SharedString = match driver.preview_row_edit(&database, &table, &edit) {
            Ok(sql) => sql.into(),
            Err(error) => {
                window.push_notification(Notification::error(error.to_string()), cx);
                return;
            }
        };
        let view = cx.weak_entity();

        window.open_dialog(cx, move |dialog, _, cx| {
            let (view, driver, database, table, edit) = (
                view.clone(),
                driver.clone(),
                database.clone(),
                table.clone(),
                edit.clone(),
            );
            dialog.title(tr("edit.confirm")).w(px(640.)).child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .id("sql-preview")
                            .p_2()
                            .rounded(cx.theme().radius)
                            .bg(cx.theme().muted)
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(preview.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .child(
                                Button::new("cancel")
                                    .label(tr("edit.cancel"))
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(Button::new("run").primary().label(tr("edit.run")).on_click(
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let request = (
                                        driver.clone(),
                                        database.clone(),
                                        table.clone(),
                                        edit.clone(),
                                    );
                                    let _ = view
                                        .update(cx, |_, cx| DataView::apply(request, window, cx));
                                },
                            )),
                    ),
            )
        });
    }

    pub(crate) fn apply(
        (driver, database, table, edit): (Arc<MySqlDriver>, String, String, RowEdit),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result =
                backend::run(async move { driver.apply_row_edit(&database, &table, &edit).await })
                    .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => this.load(window, cx),
                Err(error) => window.push_notification(Notification::error(error.to_string()), cx),
            });
        })
        .detach();
    }

    fn turn_page(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.page = if forward {
            self.page + 1
        } else {
            self.page.saturating_sub(1)
        };
        self.load(window, cx);
    }
}

impl Render for DataView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.source.is_none() {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child(tr("app.pick_table"));
        }
        let shown = self.grid.read(cx).delegate().data.rows.len() as u64;
        let from = if shown == 0 {
            0
        } else {
            self.page * PAGE_SIZE + 1
        };
        let to = self.page * PAGE_SIZE + shown;
        let range = rust_i18n::t!("data.range", from = from, to = to, total = self.total);
        let status = if self.loading {
            tr("app.loading")
        } else {
            range.to_string().into()
        };

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.filter)))
                    .child(
                        Button::new("refresh")
                            .label(tr("data.refresh"))
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                    ),
            )
            .children(self.error.clone().map(|error| {
                div()
                    .px_2()
                    .pb_2()
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(DataTable::new(&self.grid).stripe(true)),
            )
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .justify_end()
                    .child(div().text_sm().child(status))
                    .child(
                        Button::new("previous")
                            .label(tr("data.previous"))
                            .disabled(self.loading || self.page == 0)
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.turn_page(false, window, cx)
                                }),
                            ),
                    )
                    .child(
                        Button::new("next")
                            .label(tr("data.next"))
                            .disabled(self.loading || to >= self.total)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.turn_page(true, window, cx)),
                            ),
                    ),
            )
    }
}
