//! The paginated, sortable, editable contents of one table.

use std::cell::Cell;
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use arumu_core::format::Output;
use arumu_core::format::RowFormat;
use arumu_core::sql::Syntax;
use arumu_core::transfer::{self, ExportFormat};
use arumu_core::{CellValue, ColumnInfo, Connection, ForeignKey, RowEdit, Sort, TableQuery, Value};
use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div, px,
};
use gpui_component::Selectable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::date_picker::{DatePicker, DatePickerEvent, DatePickerState, DateTime};
use gpui_component::input::{Escape, Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::select::{SearchableVec, Select, SelectEvent};
use gpui_component::table::{TableEvent, TableState};
use gpui_component::time_field::TimePrecision;
use gpui_component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};

use gpui_kit_assets::IconName as KitIcon;

use crate::filters::{Changed, FilterBar};
use crate::grid::{CellAction, CellEditor, Grid, sorted_by};
use crate::import_dialog::{Import, ImportDialog};
use crate::row_form::{NewRow, RowForm};
use crate::structure_forms::{choice, selected};
use crate::ui::{notify_error, striped_table};
use crate::{EditSelected, Find, backend, tr};

/// Which rows an export takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// The rows shown.
    Page,
    /// The rows marked.
    Marked,
    /// Every row the filter lets through.
    All,
}

const PAGE_SIZE: u64 = 500;
/// The intervals the rows can be reloaded at, in seconds; zero is never.
const AUTO_REFRESH_SECONDS: [u64; 5] = [0, 5, 10, 30, 60];

/// Values that a column of this type is often set to.
fn quick_values(column_type: &str, syntax: Syntax) -> Vec<(SharedString, CellValue)> {
    let kind = column_type.to_ascii_lowercase();
    let expr = |sql: &str| (sql.to_owned().into(), CellValue::Expr(sql.to_owned()));
    let text = |label: &str, value: &str| {
        let value = CellValue::Value(Value::text(value));
        (label.to_owned().into(), value)
    };
    let mysql = syntax == Syntax::MySql;
    let mut values = Vec::new();
    if kind.starts_with("datetime") || kind.starts_with("timestamp") {
        if syntax != Syntax::Sqlite {
            values.push(expr(if mysql { "NOW()" } else { "now()" }));
        }
        values.push(expr("CURRENT_TIMESTAMP"));
    } else if kind == "date" {
        values.push(expr("CURRENT_DATE"));
    } else if kind.starts_with("uuid") && syntax != Syntax::Sqlite {
        values.push(expr(if mysql { "UUID()" } else { "gen_random_uuid()" }));
    } else if kind.starts_with("tinyint") || kind.starts_with("bool") {
        let numbers = mysql || syntax == Syntax::Sqlite;
        let (yes, no) = if numbers {
            ("1", "0")
        } else {
            ("true", "false")
        };
        values.push(text("TRUE", yes));
        values.push(text("FALSE", no));
    } else if kind.starts_with("json") {
        values.push(text("{}", "{}"));
        values.push(text("[]", "[]"));
    }
    values
}

/// Tables whose page, order and filter are kept while others are looked at.
const REMEMBERED: usize = 24;

/// A connection (by address), database and table.
type TableKey = (usize, String, String);

struct Remembered {
    queued: Vec<RowEdit>,
    page: u64,
    sort: Vec<Sort>,
    filter: String,
    widths: Option<(Vec<String>, Vec<Pixels>)>,
    hidden: std::collections::BTreeSet<String>,
}

impl Source {
    fn key(&self) -> TableKey {
        let connection = Arc::as_ptr(&self.driver).cast::<()>() as usize;
        (connection, self.database.clone(), self.table.clone())
    }
}

/// What a date picker has to offer for a column: `Some(true)` if it holds a time of day too.
fn date_kind(column_type: &str) -> Option<bool> {
    let kind = column_type.to_ascii_lowercase();
    if kind.contains("timestamp") || kind.contains("datetime") {
        Some(true)
    } else if kind == "date" || kind.starts_with("date ") || kind.starts_with("date(") {
        Some(false)
    } else {
        None
    }
}

/// The value of a date picker, written as the database reads it.
fn written_date(value: &DateTime, with_time: bool) -> Option<String> {
    let value = value.start()?;
    Some(
        value
            .strftime(if with_time {
                "%Y-%m-%d %H:%M:%S"
            } else {
                "%Y-%m-%d"
            })
            .to_string(),
    )
}

/// Rows read from a table to pick the value of a key from.
const LOOKUP_ROWS: u64 = 500;

/// The values of `referenced` in `rows`, each with a label: the value, and what the first other
/// text column of the row says.
fn lookup_options(rows: &arumu_core::Rows, referenced: &str) -> Vec<(String, String)> {
    let Some(key) = rows.columns.iter().position(|c| c == referenced) else {
        return Vec::new();
    };
    let text = |value: &Value| match value {
        Value::Text(text) => Some(text.to_string()),
        _ => None,
    };
    rows.rows
        .iter()
        .filter_map(|row| {
            let value = text(row.get(key)?)?;
            let note = row
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != key)
                .find_map(|(_, v)| text(v).filter(|t| !t.is_empty() && t.parse::<f64>().is_err()));
            let label = match note {
                Some(note) => format!("{value} · {note}"),
                None => value.clone(),
            };
            Some((value, label))
        })
        .collect()
}

struct Source {
    driver: Connection,
    database: String,
    table: String,
    columns: Vec<ColumnInfo>,
    /// Read with the first page of the table.
    foreign_keys: Option<Vec<ForeignKey>>,
}

pub struct DataView {
    source: Option<Source>,
    pub(crate) grid: Entity<TableState<Grid>>,
    pub(crate) filter: Entity<InputState>,
    pub(crate) filters: Entity<FilterBar>,
    /// What the conditions last wrote into the box.
    built_filter: String,
    /// The filter in effect, which the box only replaces on Enter.
    applied_filter: String,
    pub(crate) sort: Vec<Sort>,
    pub(crate) page: u64,
    /// Oldest first.
    memory: Vec<(TableKey, Remembered)>,
    pub(crate) total: u64,
    /// The user has asked, this session, not to confirm updates or deletions.
    pub(crate) skip_update: bool,
    pub(crate) skip_delete: bool,
    /// Edits are kept to be posted together instead of run one by one.
    pub(crate) batch: bool,
    /// The edits kept, which show on the rows as if made.
    pub(crate) queued: Vec<RowEdit>,
    /// How many of the queued edits are being posted.
    posting: usize,
    pub(crate) loading: bool,
    error: Option<SharedString>,
    /// Bumped on every load so that a late response is dropped.
    generation: u64,
    pub(crate) import_dialog: Option<Entity<ImportDialog>>,
    /// Keeps the open insert or import dialog connected.
    form_subscription: Option<Subscription>,
    /// Listens to the input of the cell being edited.
    edit_subscription: Option<Subscription>,
    /// The box to look for text in the rows on view, when open.
    pub(crate) find: Entity<InputState>,
    pub(crate) find_open: bool,
    /// Seconds between reloads of the rows; zero for never.
    pub(crate) auto_seconds: u64,
    auto_refresh: Option<gpui::Task<()>>,
    /// The cells found, and which one the search is on.
    pub(crate) matches: Vec<(usize, usize)>,
    pub(crate) at_match: usize,
    _subscriptions: Vec<Subscription>,
    pub(crate) lookup_subscription: Option<Subscription>,
    pub(crate) calendar_subscription: Option<Subscription>,
}

impl DataView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view: WeakEntity<Self> = cx.weak_entity();
        let actions = view.clone();
        let delegate = Grid::editable(
            move |change, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.sort = sorted_by(&this.sort, &change);
                    this.page = 0;
                    this.load(window, cx);
                });
            },
            move |action, row, column, window, cx| {
                let _ = actions.update(cx, |this, cx| {
                    this.act(action, row, column, window, cx);
                });
            },
        );
        let grid = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .cell_selectable(true)
                .select_on_modifier_click(false)
        });
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(tr("data.filter")));
        let filters = cx.new(|_| FilterBar::default());
        let find = cx.new(|cx| InputState::new(window, cx).placeholder(tr("data.find")));
        let subscriptions = vec![
            cx.subscribe_in(
                &find,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.search(window, cx),
                    InputEvent::PressEnter { shift, .. } => this.step(!shift, window, cx),
                    _ => {}
                },
            ),
            // The conditions are written into the box, where they can be adjusted.
            cx.subscribe_in(
                &filters,
                window,
                |this, filters, _: &Changed, window, cx| {
                    let Some(source) = &this.source else { return };
                    let condition = filters.read(cx).condition(&source.driver, cx);
                    // Nothing built before or now: leave what was typed in the box.
                    if condition.is_empty() && this.built_filter.is_empty() {
                        return;
                    }
                    this.built_filter.clone_from(&condition);
                    this.filter
                        .update(cx, |f, cx| f.set_value(condition, window, cx));
                    this.apply_filter(window, cx);
                },
            ),
            cx.subscribe_in(
                &filter,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.apply_filter(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &grid,
                window,
                |this, _, event: &TableEvent, window, cx| match event {
                    TableEvent::DoubleClickedCell(row, column) => {
                        let column = this.grid.read(cx).delegate().data_column(*column);
                        if let Some(column) = column {
                            this.edit_in_place(*row, column, None, window, cx);
                        }
                    }
                    TableEvent::ColumnWidthsChanged(widths) => this.grid.update(cx, |grid, _| {
                        let delegate = grid.delegate_mut();
                        let names = delegate.shown_names();
                        // The row numbers have a width of their own.
                        let widths = widths.get(delegate.lead()..).unwrap_or_default();
                        if names.len() == widths.len() {
                            delegate.widths = Some((names, widths.to_vec()));
                        }
                    }),
                    _ => {}
                },
            ),
        ];
        DataView {
            source: None,
            grid,
            filter,
            filters,
            built_filter: String::new(),
            applied_filter: String::new(),
            sort: Vec::new(),
            page: 0,
            memory: Vec::new(),
            total: 0,
            skip_update: false,
            skip_delete: false,
            loading: false,
            error: None,
            generation: 0,
            import_dialog: None,
            form_subscription: None,
            edit_subscription: None,
            find,
            find_open: false,
            auto_seconds: 0,
            auto_refresh: None,
            matches: Vec::new(),
            at_match: 0,
            _subscriptions: subscriptions,
            batch: false,
            queued: Vec::new(),
            posting: 0,
            lookup_subscription: None,
            calendar_subscription: None,
        }
    }

    pub fn show(
        &mut self,
        driver: Connection,
        database: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remember(cx);
        let source = Source {
            driver,
            database,
            table,
            columns: Vec::new(),
            foreign_keys: None,
        };
        let key = source.key();
        self.source = Some(source);
        let known = self.memory.iter().position(|(k, _)| *k == key);
        let state = known.map(|i| self.memory.remove(i).1);
        let (page, sort, filter, widths, hidden, queued) = match state {
            Some(s) => (s.page, s.sort, s.filter, s.widths, s.hidden, s.queued),
            None => Default::default(),
        };
        self.queued = queued;
        self.page = page;
        self.sort = sort;
        self.applied_filter = filter.clone();
        self.filter
            .update(cx, |f, cx| f.set_value(filter, window, cx));
        self.grid.update(cx, |grid, _| {
            grid.delegate_mut().widths = widths;
            grid.delegate_mut().hidden = hidden;
        });
        self.filters.update(cx, |f, cx| f.clear(cx));
        self.built_filter.clear();
        self.clear(cx);
        self.load(window, cx);
    }

    /// Notes how the table in view is being looked at.
    fn remember(&mut self, cx: &mut Context<Self>) {
        let Some(source) = &self.source else { return };
        let key = source.key();
        let state = Remembered {
            queued: self.queued.clone(),
            page: self.page,
            sort: self.sort.clone(),
            filter: self.applied_filter.clone(),
            widths: self.grid.read(cx).delegate().widths.clone(),
            hidden: self.grid.read(cx).delegate().hidden.clone(),
        };
        self.memory.retain(|(k, _)| *k != key);
        self.memory.push((key, state));
        if self.memory.len() > REMEMBERED {
            self.memory.remove(0);
        }
    }

    /// Forgets the tables that belong to `driver`.
    pub fn close(&mut self, driver: &Connection, cx: &mut Context<Self>) {
        let connection = Arc::as_ptr(driver).cast::<()>() as usize;
        self.memory.retain(|(key, _)| key.0 != connection);
        if self
            .source
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(&s.driver, driver))
        {
            self.source = None;
            self.queued.clear();
            self.generation += 1;
            self.clear(cx);
        }
    }

    /// Reads the table again after its columns or keys have changed.
    pub fn structure_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The column sorted by may no longer exist.
        self.sort.clear();
        self.load(window, cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.total = 0;
        self.error = None;
        self.loading = false;
        self.grid.update(cx, |grid, cx| {
            grid.delegate_mut().set(Default::default(), &[]);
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

    fn edit_selected(&mut self, _: &EditSelected, window: &mut Window, cx: &mut Context<Self>) {
        // The key also reaches here from a cell's input and from its menu.
        let focused = self.grid.focus_handle(cx).is_focused(window);
        let selected = self.grid.read(cx).selected_cell();
        let column = selected.and_then(|(_, c)| self.grid.read(cx).delegate().data_column(c));
        match (selected, column) {
            (Some((row, _)), Some(column)) if focused => {
                self.edit_in_place(row, column, None, window, cx);
            }
            _ => cx.propagate(),
        }
    }

    /// Reloads the rows every `seconds`, or stops doing so for zero.
    pub(crate) fn set_auto_refresh(
        &mut self,
        seconds: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.auto_seconds = seconds;
        self.auto_refresh = (seconds > 0).then(|| {
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(seconds))
                        .await;
                    let alive = this.update_in(cx, |this, window, cx| {
                        // Not under the hands of someone who is typing in a cell.
                        let typing = this.grid.read(cx).delegate().editor.is_some();
                        if !typing && !this.loading {
                            this.load(window, cx);
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
        });
        cx.notify();
    }

    pub(crate) fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = &self.source else { return };
        let driver = source.driver.clone();
        let query = TableQuery {
            database: source.database.clone(),
            table: source.table.clone(),
            limit: PAGE_SIZE,
            offset: self.page * PAGE_SIZE,
            sort: self.sort.clone(),
            filter: self.applied_filter.clone(),
        };
        self.generation += 1;
        let generation = self.generation;
        self.loading = true;
        self.error = None;
        cx.notify();

        let need_keys = self
            .source
            .as_ref()
            .is_some_and(|s| s.foreign_keys.is_none());
        cx.spawn_in(window, async move |this, cx| {
            let response = backend::run(async move {
                let columns = driver.columns(&query.database, &query.table).await?;
                let keys = if need_keys {
                    // Only for the lookups of key columns, which can do without.
                    Some(
                        driver
                            .foreign_keys(&query.database, &query.table)
                            .await
                            .unwrap_or_default(),
                    )
                } else {
                    None
                };
                Ok((columns, keys, driver.table_data(&query).await?))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match response {
                    Ok((columns, keys, page)) => {
                        if let (Some(source), Some(keys)) = (&mut this.source, keys) {
                            source.foreign_keys = Some(keys);
                        }
                        this.total = page.total;
                        // Rows may have gone since this page was last seen.
                        if page.data.rows.is_empty() && this.page > this.last_page() {
                            this.page = this.last_page();
                            this.load(window, cx);
                            return;
                        }
                        let syntax = this.source.as_ref().map(|s| s.driver.syntax());
                        let quick = page
                            .data
                            .columns
                            .iter()
                            .map(|name| {
                                let column = columns.iter().find(|c| c.name == *name);
                                match (column, syntax) {
                                    (Some(c), Some(syntax)) => quick_values(&c.column_type, syntax),
                                    _ => Vec::new(),
                                }
                            })
                            .collect();
                        let names = columns.iter().map(|c| c.name.clone()).collect();
                        this.filters.update(cx, |filters, cx| {
                            filters.columns = names;
                            cx.notify();
                        });
                        let keys = columns
                            .iter()
                            .filter(|c| c.primary_key)
                            .map(|c| c.name.clone())
                            .collect();
                        if let Some(source) = &mut this.source {
                            source.columns = columns;
                        }
                        let sort = this.sort.clone();
                        // Edits kept still show on the rows.
                        let mut data = page.data;
                        let mut marks = crate::batch::Marks::default();
                        for edit in &this.queued {
                            marks.apply(&mut data, edit);
                        }
                        // An input that goes away takes the focus with it.
                        if this.grid.read(cx).delegate().editor.is_some() {
                            this.grid.focus_handle(cx).focus(window, cx);
                        }
                        this.grid.update(cx, |grid, cx| {
                            // The same place stays selected, to go on from there.
                            let selected = grid
                                .selected_cell()
                                .and_then(|(r, c)| Some((r, grid.delegate().data_column(c)?)));
                            grid.delegate_mut().keys = keys;
                            grid.delegate_mut().set(data, &sort);
                            grid.delegate_mut().marks = marks;
                            grid.delegate_mut().quick = quick;
                            grid.clear_selection(cx);
                            grid.refresh(cx);
                            let rows = grid.delegate().data.rows.len();
                            if let Some((row, column)) = selected
                                && row < rows
                                && let Some(column) = grid.delegate().shown_column(column)
                            {
                                grid.set_selected_cell(row, column, cx);
                            }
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
            Value::Binary(bytes) => {
                let dump: SharedString = arumu_core::format::hex_dump(bytes, 2048).into();
                let size = bytes.len();
                self.show_binary(row, column, size, dump, window, cx);
                return;
            }
        };
        // A column that points at another table can pick from the rows of that table.
        let reference = self.source.as_ref().and_then(|source| {
            let key = source
                .foreign_keys
                .iter()
                .flatten()
                .find(|k| k.columns == [name.clone()] && k.referenced_columns.len() == 1)?;
            Some((
                source.driver.clone(),
                source.database.clone(),
                key.referenced_table.clone(),
                key.referenced_columns[0].clone(),
            ))
        });
        let dated = self
            .source
            .as_ref()
            .and_then(|s| s.columns.iter().find(|c| c.name == name))
            .and_then(|c| date_kind(&c.column_type));
        let Some((driver, database, table, referenced)) = reference else {
            return self.open_edit((key, name, current), Vec::new(), dated, window, cx);
        };
        cx.spawn_in(window, async move |this, cx| {
            let query = TableQuery {
                database,
                table,
                limit: LOOKUP_ROWS,
                offset: 0,
                sort: Vec::new(),
                filter: String::new(),
            };
            let page = backend::run(async move { driver.table_data(&query).await }).await;
            let options = page.map_or_else(
                |_| Vec::new(),
                |page| lookup_options(&page.data, &referenced),
            );
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_edit((key, name, current), options, dated, window, cx)
            });
        })
        .detach();
    }

    /// The dialog that edits a cell: a memo, buttons that turn it into an edit, and a list of the
    /// values the cell can take if it refers to another table.
    fn open_edit(
        &mut self,
        (key, name, current): (Vec<(String, Value)>, String, String),
        options: Vec<(String, String)>,
        dated: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A memo: several lines, as long text needs.
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(10)
                .default_value(current.clone())
        });
        let lookup = (!options.is_empty()).then(|| {
            let at = options.iter().position(|(value, _)| *value == current);
            let labels = options
                .iter()
                .map(|(_, label)| label.clone().into())
                .collect();
            choice(labels, at.unwrap_or(0), window, cx)
        });
        // A date column has a calendar, which writes its choice in the memo.
        let mut calendar = None;
        self.calendar_subscription = None;
        if let Some(with_time) = dated {
            let picker = cx.new(|cx| {
                let state = DatePickerState::new(window, cx).date_format("%Y-%m-%d");
                if with_time {
                    state.time_precision(TimePrecision::Second)
                } else {
                    state
                }
            });
            if let Ok(value) = current.trim().parse::<jiff::civil::DateTime>() {
                picker.update(cx, |picker, cx| picker.set_date_time(value, window, cx));
            } else if let Ok(value) = current.trim().parse::<jiff::civil::Date>() {
                let midnight = value.to_datetime(jiff::civil::Time::midnight());
                picker.update(cx, |picker, cx| picker.set_date_time(midnight, window, cx));
            }
            let input = input.clone();
            self.calendar_subscription = Some(cx.subscribe_in(
                &picker,
                window,
                move |_, _, event: &DatePickerEvent, window, cx| {
                    let DatePickerEvent::Change(value) = event;
                    if let Some(text) = written_date(value, with_time) {
                        input.update(cx, |input, cx| input.set_value(text, window, cx));
                    }
                },
            ));
            calendar = Some(picker);
        }
        self.lookup_subscription = lookup.as_ref().map(|lookup| {
            let (input, options) = (input.clone(), options.clone());
            cx.subscribe_in(
                lookup,
                window,
                move |_, lookup, _: &SelectEvent<SearchableVec<SharedString>>, window, cx| {
                    let at = selected(lookup, cx);
                    if let Some((value, _)) = options.get(at) {
                        let value = value.clone();
                        input.update(cx, |input, cx| input.set_value(value, window, cx));
                    }
                },
            )
        });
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
                v_flex()
                    .gap_3()
                    .children(lookup.as_ref().map(Select::new))
                    .children(calendar.as_ref().map(DatePicker::new))
                    .child(Textarea::new(&input))
                    .child(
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

    pub(crate) fn act(
        &mut self,
        action: CellAction,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            CellAction::Edit => self.edit_cell(row, column, window, cx),
            CellAction::Paste => {
                let text = cx.read_from_clipboard().and_then(|item| item.text());
                if let Some(text) = text {
                    self.edit_in_place(row, column, Some(text), window, cx);
                }
            }
            CellAction::Set(value) => {
                let name = self.grid.read(cx).delegate().data.columns.get(column);
                let name = name.cloned();
                match (self.key_of(row, cx), name) {
                    (Some(key), Some(column)) => {
                        self.confirm(RowEdit::Update { key, column, value }, window, cx)
                    }
                    _ => window.push_notification(Notification::warning(tr("data.no_key")), cx),
                }
            }
            CellAction::Filter(quick) => {
                let delegate = self.grid.read(cx).delegate();
                let name = delegate.data.columns.get(column).cloned();
                let value = delegate.data.rows.get(row).and_then(|r| r.get(column));
                // A binary value is no use in a condition.
                let text = match value {
                    Some(Value::Text(text)) => Some(text.to_string()),
                    Some(Value::Binary(_)) => return,
                    _ => None,
                };
                if let Some(name) = name {
                    self.filters.update(cx, |filters, cx| {
                        filters.add_quick(name, quick, text.as_deref(), window, cx)
                    });
                }
            }
            CellAction::DuplicateRow => {
                self.duplicate_row(row, window, cx);
            }
            CellAction::LoadFile => self.load_file(row, column, window, cx),
            CellAction::SaveFile => self.save_file(row, column, window, cx),
            CellAction::CopyRows(format) => self.copy_rows(row, format, window, cx),
            CellAction::DeleteRow => {
                let rows = self.grid.read(cx).delegate().rows_for(row);
                let keys: Option<Vec<_>> = rows.iter().map(|&row| self.key_of(row, cx)).collect();
                match keys {
                    Some(keys) => {
                        let edits = keys
                            .into_iter()
                            .map(|key| RowEdit::Delete { key })
                            .collect();
                        self.confirm_all(edits, window, cx)
                    }
                    None => window.push_notification(Notification::warning(tr("data.no_key")), cx),
                }
            }
        }
    }

    /// A dialog with the bytes of a cell as a hex dump, which can be written to a file or replaced
    /// by one.
    fn show_binary(
        &mut self,
        row: usize,
        column: usize,
        size: usize,
        dump: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let act = |id: &'static str, label: &'static str, action: CellAction| {
                let view = view.clone();
                Button::new(id)
                    .label(tr(label))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let (view, action) = (view.clone(), action.clone());
                        window.defer(cx, move |window, cx| {
                            let _ = view
                                .update(cx, |this, cx| this.act(action, row, column, window, cx));
                        });
                    })
            };
            dialog
                .title(rust_i18n::t!("data.binary_size", size = size).to_string())
                .w(px(640.))
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            div()
                                .id("hex-dump")
                                .max_h(px(320.))
                                .overflow_scroll()
                                .p_2()
                                .rounded(cx.theme().radius)
                                .bg(cx.theme().muted)
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_xs()
                                .whitespace_nowrap()
                                .child(dump.clone()),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .justify_end()
                                .child(act("hex-save", "cell.save_file", CellAction::SaveFile))
                                .child(act("hex-load", "cell.load_file", CellAction::LoadFile)),
                        ),
                )
        });
    }

    /// Asks for a file to put in the cell.
    fn load_file(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.set_from_file(row, column, path, window, cx)
            });
        })
        .detach();
    }

    /// Sets the cell to what `path` holds: bytes for a binary column, text for the others.
    pub(crate) fn set_from_file(
        &mut self,
        row: usize,
        column: usize,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let Some(key) = self.key_of(row, cx) else {
            return window.push_notification(Notification::warning(tr("data.no_key")), cx);
        };
        let Some(name) = self
            .grid
            .read(cx)
            .delegate()
            .data
            .columns
            .get(column)
            .cloned()
        else {
            return;
        };
        let binary = source
            .columns
            .iter()
            .find(|c| c.name == name)
            .is_some_and(|c| arumu_core::search::is_binary(&c.column_type));
        let target = (
            source.driver.clone(),
            source.database.clone(),
            source.table.clone(),
        );
        cx.spawn_in(window, async move |this, cx| {
            let value = backend::run(async move {
                let bytes = std::fs::read(path)?;
                Ok(if binary {
                    Value::Binary(bytes.into())
                } else {
                    let text = String::from_utf8(bytes).map_err(|_| {
                        arumu_core::Error::Invalid("the file is not text, and the column is".into())
                    })?;
                    Value::text(text)
                })
            })
            .await;
            let _ = this.update_in(cx, |_, window, cx| match value {
                // The file was chosen, and its contents are too long to read as a statement.
                Ok(value) => {
                    let edit = RowEdit::Update {
                        key,
                        column: name,
                        value: CellValue::Value(value),
                    };
                    Self::apply((target.0, target.1, target.2, vec![edit]), window, cx)
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Asks where to write the value of a cell.
    fn save_file(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = std::env::home_dir().unwrap_or_default();
        let path = cx.prompt_for_new_path(&home, Some("value"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.write_cell(row, column, path, window, cx)
            });
        })
        .detach();
    }

    /// Writes the value of a cell to `path`: its bytes, or its text.
    pub(crate) fn write_cell(
        &mut self,
        row: usize,
        column: usize,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bytes: Vec<u8> = match self
            .grid
            .read(cx)
            .delegate()
            .data
            .rows
            .get(row)
            .and_then(|r| r.get(column))
        {
            Some(Value::Text(text)) => text.as_bytes().to_vec(),
            Some(Value::Binary(bytes)) => bytes.to_vec(),
            _ => {
                return window
                    .push_notification(Notification::warning(tr("cell.nothing_to_save")), cx);
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            let written = backend::run(async move { Ok(std::fs::write(path, bytes)?) }).await;
            let _ = this.update_in(cx, |_, window, cx| match written {
                Ok(()) => window.push_notification(Notification::success(tr("data.exported")), cx),
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Copies the rows an action on `row` is for, written in `format`.
    fn copy_rows(
        &mut self,
        row: usize,
        format: RowFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let grid = self.grid.read(cx);
        let delegate = grid.delegate();
        let rows = delegate.rows_for(row);
        let data = &delegate.data;
        let selected: Vec<&[Value]> = rows
            .iter()
            .filter_map(|&r| data.rows.get(r).map(|row| row.as_slice()))
            .collect();
        // Which of the columns hold numbers, as JSON writes them.
        let numeric: Vec<bool> = data
            .columns
            .iter()
            .map(|name| {
                source
                    .columns
                    .iter()
                    .find(|c| c.name == *name)
                    .is_some_and(|c| arumu_core::format::is_numeric(&c.column_type))
            })
            .collect();
        let text = arumu_core::format::format_rows(
            &*source.driver,
            format,
            &source.table,
            &data.columns,
            &numeric,
            &selected,
        );
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let count = selected.len();
        let message = rust_i18n::t!("data.rows_copied", count = count).to_string();
        window.push_notification(Notification::info(message), cx);
    }

    /// Puts an input in the cell, holding `text` or else its value. Enter saves,
    /// Escape or leaving the input cancels.
    pub(crate) fn edit_in_place(
        &mut self,
        row: usize,
        column: usize,
        text: Option<String>,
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
        let text = text.unwrap_or(current);
        // A one-line input would lose the line breaks.
        if text.contains('\n') {
            self.edit_cell(row, column, window, cx);
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        self.edit_subscription = Some(cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                let submitted = match event {
                    InputEvent::PressEnter { .. } => true,
                    InputEvent::Blur => false,
                    _ => return,
                };
                // Leaving the input after submitting changes nothing more.
                let editing = this.grid.read(cx).delegate().editor.as_ref();
                if editing.is_none_or(|e| e.input != *input) {
                    return;
                }
                let value = CellValue::Value(Value::text(input.read(cx).value().to_string()));
                this.grid.update(cx, |grid, cx| {
                    grid.delegate_mut().editor = None;
                    cx.notify();
                });
                if submitted {
                    this.grid.focus_handle(cx).focus(window, cx);
                    let edit = RowEdit::Update {
                        key: key.clone(),
                        column: name.clone(),
                        value,
                    };
                    this.confirm(edit, window, cx);
                }
            },
        ));
        input.update(cx, |input, cx| input.focus(window, cx));
        self.grid.update(cx, |grid, cx| {
            grid.delegate_mut().editor = Some(CellEditor { row, column, input });
            cx.notify();
        });
    }

    /// Shows the statement and runs it once accepted.
    pub(crate) fn confirm(&mut self, edit: RowEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_all(vec![edit], window, cx)
    }

    /// As [`DataView::confirm`] for several edits, which are shown together and run in order,
    /// the first failure stopping the rest.
    pub(crate) fn confirm_all(
        &mut self,
        edits: Vec<RowEdit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.batch {
            self.queue(edits, cx);
        } else {
            self.confirm_now(edits, false, window, cx);
        }
    }

    /// Keeps `edits` to be posted later, showing them on the rows.
    fn queue(&mut self, edits: Vec<RowEdit>, cx: &mut Context<Self>) {
        self.grid.update(cx, |grid, cx| {
            let delegate = grid.delegate_mut();
            let mut marks = std::mem::take(&mut delegate.marks);
            for edit in &edits {
                marks.apply(&mut delegate.data, edit);
            }
            delegate.marks = marks;
            grid.refresh(cx);
        });
        self.queued.extend(edits);
        cx.notify();
    }

    /// Runs the edits kept, after showing them.
    pub(crate) fn post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let edits = self.queued.clone();
        if !edits.is_empty() {
            self.confirm_now(edits, true, window, cx);
        }
    }

    /// Forgets the edits kept and shows the rows as they are.
    pub(crate) fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.queued.clear();
        self.load(window, cx);
    }

    /// Shows the statements and runs them once accepted; `posting` if they are the edits kept.
    fn confirm_now(
        &mut self,
        edits: Vec<RowEdit>,
        posting: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let driver = source.driver.clone();
        let (database, table) = (source.database.clone(), source.table.clone());
        let deletes = edits.iter().all(|e| matches!(e, RowEdit::Delete { .. }));
        let skip = if deletes {
            self.skip_delete
        } else {
            self.skip_update
        };
        if skip {
            if posting {
                self.posting = edits.len();
            }
            Self::apply((driver, database, table, edits), window, cx);
            return;
        }
        let previews: Result<Vec<String>, _> = edits
            .iter()
            .map(|edit| driver.preview_row_edit(&database, &table, edit))
            .collect();
        let preview: SharedString = match previews {
            Ok(sql) => sql.join("\n").into(),
            Err(error) => {
                window.push_notification(Notification::error(error.to_string()), cx);
                return;
            }
        };
        let view = cx.weak_entity();
        let dont_ask = Rc::new(Cell::new(false));

        window.open_dialog(cx, move |dialog, _, cx| {
            let checked = dont_ask.clone();
            let checkbox = Checkbox::new("dont-ask")
                .label(tr("edit.dont_ask"))
                .checked(dont_ask.get())
                .on_click(move |value, window, _| {
                    checked.set(*value);
                    window.refresh();
                });
            let dont_ask = dont_ask.clone();
            let (view, driver, database, table, edits) = (
                view.clone(),
                driver.clone(),
                database.clone(),
                table.clone(),
                edits.clone(),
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
                            .child(checkbox)
                            .child(div().flex_1())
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
                                        edits.clone(),
                                    );
                                    let _ = view.update(cx, |this, cx| {
                                        if dont_ask.get() && deletes {
                                            this.skip_delete = true;
                                        } else if dont_ask.get() {
                                            this.skip_update = true;
                                        }
                                        if posting {
                                            this.posting = request.3.len();
                                        }
                                        DataView::apply(request, window, cx)
                                    });
                                },
                            )),
                    ),
            )
        });
    }

    pub(crate) fn apply(
        (driver, database, table, edits): (Connection, String, String, Vec<RowEdit>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let deletes = edits.iter().all(|e| matches!(e, RowEdit::Delete { .. }));
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                for (done, edit) in edits.iter().enumerate() {
                    if let Err(error) = driver.apply_row_edit(&database, &table, edit).await {
                        return Ok((done, Some(error)));
                    }
                }
                Ok((edits.len(), None))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (done, error) = match result {
                    Ok(result) => result,
                    Err(error) => (0, Some(error)),
                };
                // What ran is not kept any more, and what did not stays to be posted again.
                let posted = std::mem::take(&mut this.posting);
                if posted > 0 {
                    this.queued.drain(..done.min(this.queued.len()));
                }
                if let Some(error) = &error {
                    window.push_notification(Notification::error(error.to_string()), cx);
                }
                if error.is_none() || posted > 0 {
                    // Another row is about to take the place of the deleted one.
                    if deletes {
                        this.grid.update(cx, |grid, cx| grid.clear_selection(cx));
                    }
                    this.load(window, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_insert(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<RowForm>> {
        self.open_insert_form(&[], "data.add_row", window, cx)
    }

    /// The form to add a row that starts with the values of `row`.
    pub(crate) fn duplicate_row(
        &mut self,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<RowForm>> {
        let data = &self.grid.read(cx).delegate().data;
        let values = data.rows.get(row)?;
        let values: Vec<(String, Value)> = data
            .columns
            .iter()
            .cloned()
            .zip(values.iter().cloned())
            .collect();
        self.open_insert_form(&values, "data.duplicate_row", window, cx)
    }

    fn open_insert_form(
        &mut self,
        values: &[(String, Value)],
        title: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<RowForm>> {
        let source = self.source.as_ref()?;
        let columns = source.columns.clone();
        if columns.is_empty() {
            return None;
        }
        let form = cx.new(|cx| RowForm::new(&columns, values, window, cx));
        self.form_subscription = Some(cx.subscribe_in(&form, window, Self::insert));
        let shown = form.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(tr(title)).w(px(640.)).child(shown.clone())
        });
        Some(form)
    }

    fn insert(
        &mut self,
        form: &Entity<RowForm>,
        row: &NewRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let driver = source.driver.clone();
        let (database, table) = (source.database.clone(), source.table.clone());
        let edit = RowEdit::Insert {
            values: row.0.clone(),
        };
        let form = form.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result =
                backend::run(async move { driver.apply_row_edit(&database, &table, &edit).await })
                    .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    window.close_dialog(cx);
                    this.load(window, cx);
                }
                // The dialog stays, so that nothing typed is lost.
                Err(error) => form.update(cx, |form, cx| {
                    form.message = Some(error.to_string().into());
                    cx.notify();
                }),
            });
        })
        .detach();
    }

    /// Asks for a CSV file, then how to map its columns.
    fn choose_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.source.is_none() {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| this.open_import(path, window, cx));
        })
        .detach();
    }

    pub(crate) fn open_import(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let file =
                backend::run(async move { transfer::parse_csv(&std::fs::read_to_string(path)?) })
                    .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let file = match file {
                    Ok(file) => file,
                    Err(error) => return notify_error(window, cx, error),
                };
                let Some(source) = &this.source else { return };
                let columns = source
                    .columns
                    .iter()
                    .filter(|c| c.generated.is_none())
                    .map(|c| c.name.clone())
                    .collect();
                let dialog = cx.new(|cx| ImportDialog::new(file, columns, window, cx));
                this.form_subscription = Some(cx.subscribe_in(&dialog, window, Self::import));
                this.import_dialog = Some(dialog.clone());
                window.open_dialog(cx, move |frame, _, _| {
                    frame
                        .title(tr("import.title"))
                        .w(px(640.))
                        .child(dialog.clone())
                });
            });
        })
        .detach();
    }

    fn import(
        &mut self,
        dialog: &Entity<ImportDialog>,
        import: &Import,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let driver = source.driver.clone();
        let (database, table) = (source.database.clone(), source.table.clone());
        let (columns, rows) = (import.columns.clone(), import.rows.clone());
        let dialog = dialog.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                driver.insert_rows(&database, &table, &columns, &rows).await
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(count) => {
                    window.close_dialog(cx);
                    this.import_dialog = None;
                    let message = rust_i18n::t!("import.done", count = count).to_string();
                    window.push_notification(Notification::success(message), cx);
                    this.load(window, cx);
                }
                Err(error) => dialog.update(cx, |dialog, cx| {
                    dialog.message = Some(error.to_string().into());
                    cx.notify();
                }),
            });
        })
        .detach();
    }

    /// Opens the box to find text in the rows on view, or closes it.
    pub(crate) fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_open {
            return self.close_find(window, cx);
        }
        self.find_open = true;
        let find = self.find.clone();
        find.update(cx, |input, cx| input.focus(window, cx));
        self.search(window, cx);
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = false;
        self.matches.clear();
        self.mark_found(cx);
        self.grid.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Looks for the text of the box in the rows on view, and goes to the first.
    pub(crate) fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let needle = self.find.read(cx).value().to_string();
        self.matches = self.grid.read(cx).delegate().find(&needle);
        self.at_match = 0;
        self.mark_found(cx);
        self.go_to_match(window, cx);
        cx.notify();
    }

    /// Goes to the next or the previous cell found, round the ends.
    pub(crate) fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.matches.len();
        if count == 0 {
            return;
        }
        self.at_match = if forward {
            (self.at_match + 1) % count
        } else {
            (self.at_match + count - 1) % count
        };
        self.mark_found(cx);
        self.go_to_match(window, cx);
        cx.notify();
    }

    fn mark_found(&mut self, cx: &mut Context<Self>) {
        let current = self.matches.get(self.at_match).copied();
        let found = self.matches.iter().copied().collect();
        self.grid.update(cx, |grid, cx| {
            grid.delegate_mut().found = found;
            grid.delegate_mut().current_match = current;
            cx.notify();
        });
    }

    fn go_to_match(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some((row, column)) = self.matches.get(self.at_match).copied() else {
            return;
        };
        self.grid.update(cx, |grid, cx| {
            if let Some(shown) = grid.delegate().shown_column(column) {
                grid.set_selected_cell(row, shown, cx);
                grid.scroll_to_row(row, cx);
                grid.scroll_to_col(shown, cx);
            }
        });
    }

    /// Shows or hides a column of the table in view. The last one shown stays.
    pub(crate) fn set_column_shown(&mut self, name: &str, shown: bool, cx: &mut Context<Self>) {
        let sort = self.sort.clone();
        self.grid.update(cx, |grid, cx| {
            let delegate = grid.delegate_mut();
            if shown {
                delegate.hidden.remove(name);
            } else {
                let others = delegate
                    .data
                    .columns
                    .iter()
                    .filter(|c| c.as_str() != name && !delegate.hidden.contains(*c))
                    .count();
                if others == 0 {
                    return;
                }
                delegate.hidden.insert(name.to_owned());
            }
            let data = delegate.data.clone();
            delegate.set(data, &sort);
            grid.clear_selection(cx);
            grid.refresh(cx);
        });
        cx.notify();
    }

    /// A window to choose which columns of the table show.
    pub(crate) fn choose_columns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let Some(data) = view.upgrade() else {
                return dialog;
            };
            let grid = data.read(cx).grid.clone();
            let delegate = grid.read(cx).delegate();
            let boxes: Vec<_> = delegate
                .data
                .columns
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    let (view, label) = (view.clone(), name.clone());
                    Checkbox::new(("column-shown", index))
                        .label(SharedString::from(name.clone()))
                        .checked(!delegate.hidden.contains(name))
                        .on_click(move |checked: &bool, window, cx| {
                            let _ = view
                                .update(cx, |this, cx| this.set_column_shown(&label, *checked, cx));
                            window.refresh();
                        })
                })
                .collect();
            let all = view.clone();
            dialog.title(tr("data.columns")).w(px(360.)).child(
                v_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .id("shown-columns")
                            .gap_1()
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .children(boxes),
                    )
                    .child(
                        h_flex().justify_end().child(
                            Button::new("columns-all")
                                .label(tr("export_db.all"))
                                .on_click(move |_, window, cx| {
                                    let _ = all.update(cx, |this, cx| {
                                        let names =
                                            this.grid.read(cx).delegate().data.columns.clone();
                                        for name in names {
                                            this.set_column_shown(&name, true, cx);
                                        }
                                    });
                                    window.refresh();
                                }),
                        ),
                    ),
            )
        });
    }

    fn choose_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        let marked = !self.grid.read(cx).delegate().marked.is_empty();
        let formats = choice(
            Output::all()
                .into_iter()
                .map(|o| SharedString::from(o.label()))
                .collect(),
            0,
            window,
            cx,
        );
        window.open_dialog(cx, move |dialog, _, cx| {
            let other = |id: &'static str, label: &str, scope: Scope, enabled: bool| {
                let (view, formats) = (view.clone(), formats.clone());
                Button::new(id)
                    .label(tr(label))
                    .disabled(!enabled)
                    .on_click(move |_, window, cx| {
                        let at = formats.read(cx).selected_index(cx).map_or(0, |i| i.row);
                        let all = Output::all();
                        let format = all[at.min(all.len() - 1)];
                        window.close_dialog(cx);
                        let _ =
                            view.update(cx, |this, cx| this.export_as(format, scope, window, cx));
                    })
            };
            let button = |id: &'static str, label: &str, format: ExportFormat, all: bool| {
                let view = view.clone();
                Button::new(id)
                    .label(tr(label))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = view.update(cx, |this, cx| this.export(format, all, window, cx));
                    })
            };
            dialog.title(tr("data.export")).w(px(420.)).child(
                v_flex()
                    .gap_2()
                    .child(button(
                        "csv-page",
                        "data.export_csv_page",
                        ExportFormat::Csv,
                        false,
                    ))
                    .child(button(
                        "csv-all",
                        "data.export_csv_all",
                        ExportFormat::Csv,
                        true,
                    ))
                    .child(button(
                        "sql-all",
                        "data.export_sql",
                        ExportFormat::Sql,
                        true,
                    ))
                    .child(
                        div()
                            .pt_2()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(tr("data.export_format")),
                    )
                    .child(Select::new(&formats))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(other("as-page", "data.scope_page", Scope::Page, true))
                            .child(other(
                                "as-marked",
                                "data.scope_marked",
                                Scope::Marked,
                                marked,
                            ))
                            .child(other("as-all", "data.scope_all", Scope::All, true)),
                    ),
            )
        });
    }

    /// Asks where, then writes rows in one of the text formats: the shown page, the marked rows
    /// or every row matching the filter.
    pub(crate) fn export_as(
        &mut self,
        format: Output,
        scope: Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let name = format!("{}.{}", source.table, format.extension());
        let home = std::env::home_dir().unwrap_or_default();
        let path = cx.prompt_for_new_path(&home, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.write_as(format, scope, path, window, cx)
            });
        })
        .detach();
    }

    /// Writes the rows of `scope` in `format` to the file that `path` will name.
    pub(crate) fn write_as(
        &mut self,
        format: Output,
        scope: Scope,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let driver = source.driver.clone();
        let (database, table) = (source.database.clone(), source.table.clone());
        let numeric_of = |names: &[String]| -> Vec<bool> {
            names
                .iter()
                .map(|name| {
                    source
                        .columns
                        .iter()
                        .find(|c| c.name == *name)
                        .is_some_and(|c| arumu_core::format::is_numeric(&c.column_type))
                })
                .collect()
        };
        let data = self.grid.read(cx).delegate().data.clone();
        let numeric = numeric_of(&data.columns);
        let marked: Vec<usize> = self
            .grid
            .read(cx)
            .delegate()
            .marked
            .iter()
            .copied()
            .collect();
        let (sort, filter) = (self.sort.clone(), self.applied_filter.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = backend::run(async move {
                let rows: Vec<Vec<Value>> = match scope {
                    Scope::Page => data.rows.clone(),
                    Scope::Marked => marked
                        .iter()
                        .filter_map(|&r| data.rows.get(r).cloned())
                        .collect(),
                    Scope::All => {
                        let mut query = TableQuery {
                            database,
                            table: table.clone(),
                            limit: transfer::EXPORT_PAGE,
                            offset: 0,
                            sort,
                            filter,
                        };
                        let mut all = Vec::new();
                        loop {
                            let page = driver.table_data(&query).await?;
                            let read = page.data.rows.len() as u64;
                            all.extend(page.data.rows);
                            query.offset += read;
                            if read == 0 || query.offset >= page.total {
                                break;
                            }
                        }
                        all
                    }
                };
                let borrowed: Vec<&[Value]> = rows.iter().map(Vec::as_slice).collect();
                let bytes = format.render(&*driver, &table, &data.columns, &numeric, &borrowed)?;
                std::fs::write(&path, bytes)?;
                Ok(rows.len() as u64)
            })
            .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(count) => {
                    let message = rust_i18n::t!("data.exported", count = count).to_string();
                    window.push_notification(Notification::success(message), cx);
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    /// Asks where, then writes the shown page or every row matching the filter.
    pub(crate) fn export(
        &mut self,
        format: ExportFormat,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = &self.source else { return };
        let extension = match format {
            ExportFormat::Csv => "csv",
            ExportFormat::Sql => "sql",
        };
        let name = format!("{}.{extension}", source.table);
        let home = std::env::home_dir().unwrap_or_default();
        let path = cx.prompt_for_new_path(&home, Some(&name));
        let driver = source.driver.clone();
        let query = TableQuery {
            database: source.database.clone(),
            table: source.table.clone(),
            limit: 0,
            offset: 0,
            sort: self.sort.clone(),
            filter: self.applied_filter.clone(),
        };
        let page = (!all).then(|| self.grid.read(cx).delegate().data.clone());

        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let result = backend::run(async move {
                let mut out = BufWriter::new(File::create(&path)?);
                match page {
                    Some(page) => {
                        let line = |values: &mut dyn Iterator<Item = String>| {
                            values.collect::<Vec<_>>().join(",")
                        };
                        let mut header = page
                            .columns
                            .iter()
                            .map(|c| transfer::csv_field(&Value::text(c.as_str())));
                        writeln!(out, "{}", line(&mut header))?;
                        for row in &page.rows {
                            writeln!(out, "{}", line(&mut row.iter().map(transfer::csv_field)))?;
                        }
                        out.flush()?;
                        Ok(page.rows.len() as u64)
                    }
                    None => transfer::export(&*driver, query, format, &mut out).await,
                }
            })
            .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(count) => {
                    let message = rust_i18n::t!("data.exported", count = count).to_string();
                    window.push_notification(Notification::success(message), cx);
                }
                Err(error) => notify_error(window, cx, error),
            });
        })
        .detach();
    }

    pub(crate) fn go_to_page(&mut self, page: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.load(window, cx);
    }

    pub(crate) fn last_page(&self) -> u64 {
        self.total.saturating_sub(1) / PAGE_SIZE
    }
}

impl Render for DataView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                        Button::new("add-row")
                            .primary()
                            .icon(KitIcon::Plus)
                            .label(tr("data.add_row"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_insert(window, cx);
                            })),
                    )
                    .child(
                        Button::new("columns")
                            .icon(KitIcon::Columns3)
                            .tooltip(tr("data.columns"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_columns(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("import")
                            .icon(KitIcon::Upload)
                            .label(tr("data.import"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_import(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("export")
                            .icon(KitIcon::Download)
                            .label(tr("data.export"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_export(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("refresh")
                            .icon(KitIcon::RefreshCw)
                            .label(tr("data.refresh"))
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                    )
                    .child(
                        Button::new("batch")
                            .label(tr("data.batch"))
                            .tooltip(tr("data.batch_hint"))
                            .selected(self.batch)
                            .disabled(!self.queued.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.batch = !this.batch;
                                cx.notify();
                            })),
                    )
                    .children((!self.queued.is_empty()).then(|| {
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("post")
                                    .primary()
                                    .label(format!("{} ({})", tr("data.post"), self.queued.len()))
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.post(window, cx)),
                                    ),
                            )
                            .child(Button::new("discard").label(tr("edit.cancel")).on_click(
                                cx.listener(|this, _, window, cx| this.discard(window, cx)),
                            ))
                    }))
                    .child({
                        let view = cx.entity();
                        let current = self.auto_seconds;
                        Button::new("auto-refresh")
                            .icon(KitIcon::Timer)
                            .tooltip(tr("data.auto_refresh"))
                            .selected(current > 0)
                            .dropdown_menu(move |menu, _, _| {
                                AUTO_REFRESH_SECONDS.iter().fold(menu, |menu, &seconds| {
                                    let view = view.clone();
                                    let label = match seconds {
                                        0 => tr("data.auto_off").to_string(),
                                        s if s < 60 => format!("{s} s"),
                                        s => format!("{} min", s / 60),
                                    };
                                    menu.item(
                                        PopupMenuItem::new(label)
                                            .checked(seconds == current)
                                            .on_click(move |_, window, cx| {
                                                let view = view.clone();
                                                window.defer(cx, move |window, cx| {
                                                    view.update(cx, |this, cx| {
                                                        this.set_auto_refresh(seconds, window, cx)
                                                    });
                                                });
                                            }),
                                    )
                                })
                            })
                    }),
            )
            .child(div().px_2().pb_2().child(self.filters.clone()))
            .children(self.find_open.then(|| {
                let count = self.matches.len();
                let label = if self.find.read(cx).value().is_empty() {
                    SharedString::default()
                } else if count == 0 {
                    tr("data.find_none")
                } else {
                    rust_i18n::t!("data.find_count", at = self.at_match + 1, count = count)
                        .to_string()
                        .into()
                };
                h_flex()
                    .px_2()
                    .pb_2()
                    .gap_2()
                    .on_action(
                        cx.listener(|this, _: &Escape, window, cx| this.close_find(window, cx)),
                    )
                    .child(div().w(px(260.)).child(Input::new(&self.find)))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(label),
                    )
                    .child(
                        Button::new("find-previous")
                            .ghost()
                            .icon(KitIcon::ChevronUp)
                            .disabled(count == 0)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.step(false, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("find-next")
                            .ghost()
                            .icon(KitIcon::ChevronDown)
                            .disabled(count == 0)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.step(true, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("find-close").ghost().icon(KitIcon::X).on_click(
                            cx.listener(|this, _, window, cx| this.close_find(window, cx)),
                        ),
                    )
            }))
            .children(self.error.clone().map(|error| {
                div()
                    .px_2()
                    .pb_2()
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .child(
                div()
                    .key_context("DataGrid")
                    .on_action(cx.listener(Self::edit_selected))
                    .on_action(
                        cx.listener(|this, _: &Find, window, cx| this.toggle_find(window, cx)),
                    )
                    .flex_1()
                    .min_h_0()
                    .child(striped_table(&self.grid, window, cx)),
            )
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .justify_end()
                    .child(div().text_sm().child(status))
                    .child(
                        Button::new("first")
                            .ghost()
                            .icon(KitIcon::ChevronsLeft)
                            .disabled(self.loading || self.page == 0)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.go_to_page(0, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("previous")
                            .ghost()
                            .icon(KitIcon::ChevronLeft)
                            .tooltip(tr("data.previous"))
                            .disabled(self.loading || self.page == 0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.go_to_page(this.page.saturating_sub(1), window, cx)
                            })),
                    )
                    .child(
                        Button::new("next")
                            .ghost()
                            .icon(KitIcon::ChevronRight)
                            .tooltip(tr("data.next"))
                            .disabled(self.loading || to >= self.total)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.go_to_page(this.page + 1, window, cx)
                            })),
                    )
                    .child(
                        Button::new("last")
                            .ghost()
                            .icon(KitIcon::ChevronsRight)
                            .disabled(self.loading || to >= self.total)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.go_to_page(this.last_page(), window, cx)
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_told_by_the_type_of_the_column() {
        assert_eq!(date_kind("date"), Some(false));
        assert_eq!(date_kind("DATE"), Some(false));
        assert_eq!(date_kind("datetime(6)"), Some(true));
        assert_eq!(date_kind("timestamp without time zone"), Some(true));
        assert_eq!(date_kind("varchar(10)"), None);
        assert_eq!(date_kind("update_count"), None);
        let when = jiff::civil::date(2024, 3, 9).at(1, 2, 3, 0);
        assert_eq!(
            written_date(&DateTime::Single(Some(when)), true).as_deref(),
            Some("2024-03-09 01:02:03")
        );
        assert_eq!(
            written_date(&DateTime::Single(Some(when)), false).as_deref(),
            Some("2024-03-09")
        );
        assert_eq!(written_date(&DateTime::Single(None), true), None);
    }

    #[test]
    fn labels_the_values_of_a_key_with_a_name() {
        let rows = arumu_core::Rows {
            columns: vec!["id".into(), "code".into(), "name".into()],
            rows: vec![
                vec![Value::text("1"), Value::text("007"), Value::text("ana")],
                vec![Value::text("2"), Value::Null, Value::Null],
            ],
            truncated: false,
        };
        // A number is no label; the first word is.
        assert_eq!(
            lookup_options(&rows, "id"),
            [("1".into(), "1 · ana".into()), ("2".into(), "2".into())]
        );
        assert!(lookup_options(&rows, "missing").is_empty());
    }
}
